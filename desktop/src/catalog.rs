use crate::{extract, filter::Filters, universal, Action};
use futures_util::{future::join, stream, StreamExt};
use mediadesk::{
    domains::{DomainMove, Recovery},
    recipe::Recipe,
    storage::SavedWebsite,
};
use std::rc::Rc;
use tao::event_loop::EventLoopProxy;

pub struct Source {
    pub recipe: Recipe,
    pub candidate: Option<DomainMove>,
    pub recovery: Recovery,
}

impl Source {
    async fn search(
        self,
        query: &str,
        context: &webkit2gtk::WebContext,
        filter: &Filters,
        clock: &extract::RateClock,
    ) -> (Recipe, Result<extract::Extracted, String>, Option<Recovery>) {
        let Self {
            recipe,
            candidate,
            recovery,
        } = self;
        let mut state = recovery.clone();
        let current = state
            .active
            .as_ref()
            .and_then(|domain| domain.recipe(&recipe).ok());
        if current.is_none() {
            state.active = None;
        }
        let current = current.as_ref().unwrap_or(&recipe);
        let result =
            match extract::run(context, Some(filter), current, query, clock, false, false).await {
                Ok(items) => {
                    state.failures = 0;
                    Ok(items)
                }
                Err(error) if error.can_recover() => {
                    if let Some(candidate) =
                        candidate.filter(|candidate| state.active.as_ref() != Some(candidate))
                    {
                        state.failures = state.failures.saturating_add(1);
                        if state.failures >= 2 && state.tried.as_ref() != Some(&candidate) {
                            state.tried = Some(candidate.clone());
                            let attempt = match candidate.recipe(&recipe) {
                                Ok(moved) => extract::run(
                                    context,
                                    Some(filter),
                                    &moved,
                                    query,
                                    clock,
                                    false,
                                    false,
                                )
                                .await
                                .map_err(|error| error.to_string()),
                                Err(error) => Err(error),
                            };
                            match attempt {
                                Ok(items) if items.invalid == 0 && !items.items.is_empty() => {
                                    state.active = Some(candidate);
                                    state.review = None;
                                    state.failures = 0;
                                    Ok(items)
                                }
                                other => {
                                    let reason = other
                                        .err()
                                        .unwrap_or_else(|| "No valid catalog sample".into());
                                    state.review =
                                        Some(format!("Replacement address needs review: {reason}"));
                                    Err(format!(
                                        "{error}. {}",
                                        state.review.as_deref().unwrap_or_default()
                                    ))
                                }
                            }
                        } else {
                            Err(if let Some(review) = &state.review {
                                format!("{error}. {review}")
                            } else {
                                error.to_string()
                            })
                        }
                    } else {
                        Err(error.to_string())
                    }
                }
                Err(error) => {
                    state.failures = 0;
                    Err(error.to_string())
                }
            };
        let changed = (state != recovery).then_some(state);
        (recipe, result, changed)
    }
}

pub struct SearchJob {
    pub request: u64,
    pub query: String,
    pub sources: Vec<Source>,
    pub websites: Vec<SavedWebsite>,
}

pub fn search(
    job: SearchJob,
    context: webkit2gtk::WebContext,
    filter: Rc<Filters>,
    clock: extract::RateClock,
    sender: EventLoopProxy<Action>,
) -> gtk::glib::JoinHandle<()> {
    let SearchJob {
        request,
        query,
        sources,
        websites,
    } = job;
    gtk::glib::MainContext::default().spawn_local(async move {
        let recipe_context = context.clone();
        let recipe_filter = filter.clone();
        let recipe_query = query.clone();
        let recipe_sender = sender.clone();
        let recipes_fut = async move {
            let work = stream::iter(sources.into_iter().map(|source| {
                source.search(&recipe_query, &recipe_context, &recipe_filter, &clock)
            }))
            .buffer_unordered(6);
            futures_util::pin_mut!(work);
            while let Some((recipe, result, recovery)) = work.next().await {
                if recipe_sender
                    .send_event(Action::Found {
                        request,
                        recipe: Box::new(recipe),
                        result,
                        recovery,
                    })
                    .is_err()
                {
                    return;
                }
            }
        };

        let site_sender = sender.clone();
        let websites_fut = async move {
            let work = stream::iter(websites.into_iter().map(|site| {
                let session = context.clone();
                let filters = filter.clone();
                let q = query.clone();
                let site_id = format!("website-{}", site.id);
                let site_label = site.label.clone();
                async move {
                    let result = universal::search_website(session, filters, site, q).await;
                    (site_id, site_label, result)
                }
            }))
            .buffer_unordered(4);
            futures_util::pin_mut!(work);
            while let Some((site_id, site_label, result)) = work.next().await {
                if site_sender
                    .send_event(Action::UniversalFound {
                        request,
                        site_id,
                        site_label,
                        result,
                    })
                    .is_err()
                {
                    return;
                }
            }
        };

        join(recipes_fut, websites_fut).await;
        let _ = sender.send_event(Action::SearchDone(request));
    })
}
