use crate::proxy::Hosts;
use adblock::lists::FilterSet;
use gtk::glib::{
    self,
    translate::{from_glib_full, ToGlibPtr},
};
use mediadesk::recipe::Recipe;
use std::{collections::HashMap, rc::Rc};
use std::{
    ffi::{c_char, c_void, CString},
    fs, io,
    os::unix::ffi::OsStrExt,
    path::Path,
    ptr::{self, NonNull},
};
use webkit2gtk::{UserContentManager, WebViewExt};

extern "C" {
    fn mediadesk_compile(
        dir: *const c_char,
        id: *const c_char,
        json: *const u8,
        len: usize,
        err: *mut *mut glib::ffi::GError,
    ) -> *mut c_void;
    fn webkit_user_content_manager_add_filter(
        manager: *mut webkit2gtk::ffi::WebKitUserContentManager,
        filter: *mut c_void,
    );
    fn webkit_user_content_filter_unref(filter: *mut c_void);
}

pub struct ContentFilter(NonNull<c_void>);
impl Drop for ContentFilter {
    fn drop(&mut self) {
        unsafe { webkit_user_content_filter_unref(self.0.as_ptr()) }
    }
}

pub const BUNDLED_RULES: &str = include_str!("../../lists/content.txt");

pub fn read_optional(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn warn(path: &Path, error: impl std::fmt::Display, warnings: &mut Vec<String>) {
    let message = format!("Skipped {}. {error}", path.display());
    eprintln!("{message}");
    warnings.push(message);
}

pub fn load_hosts(config: &Path, data: &Path, warnings: &mut Vec<String>) -> io::Result<Hosts> {
    let mut hosts = Hosts::parse(include_str!("../../lists/blocked-hosts.txt"))?;
    for path in [data.join("subscribed-hosts.txt"), config.join("hosts.txt")] {
        match read_optional(&path).and_then(|text| text.map(|text| Hosts::parse(&text)).transpose())
        {
            Ok(Some(rules)) => hosts.extend(rules),
            Ok(None) => {}
            Err(error) => warn(&path, error, warnings),
        }
    }
    Ok(hosts)
}

pub struct Filters {
    default: ContentFilter,
    sites: HashMap<String, ContentFilter>,
}

impl Filters {
    pub fn load(
        config: &Path,
        directory: &Path,
        recipes: &[Recipe],
        warnings: &mut Vec<String>,
    ) -> Result<Rc<Self>, Box<dyn std::error::Error>> {
        let default = ContentFilter::compile(config, directory, warnings)?;
        let mut sites = HashMap::new();
        for recipe in recipes {
            match ContentFilter::for_recipe(directory, recipe) {
                Ok(Some(filter)) => {
                    sites.insert(recipe.id.clone(), filter);
                }
                Ok(None) => {}
                Err(error) => {
                    let warning =
                        format!("Could not load content rules for {}. {error}", recipe.label);
                    eprintln!("{warning}");
                    warnings.push(warning);
                }
            }
        }
        Ok(Rc::new(Self { default, sites }))
    }

    pub fn attach(&self, view: &webkit2gtk::WebView, site: Option<&str>) {
        self.default.attach(view);
        if let Some(filter) = site.and_then(|id| self.sites.get(id)) {
            filter.attach(view);
        }
    }
}

impl ContentFilter {
    pub fn compile(
        config: &Path,
        directory: &Path,
        warnings: &mut Vec<String>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let path = config.join("filters.txt");
        match read_optional(&path) {
            Ok(Some(custom)) => {
                match Self::compile_text(&format!("{BUNDLED_RULES}\n{custom}"), directory) {
                    Ok(filter) => return Ok(filter),
                    Err(error) => warn(&path, error, warnings),
                }
            }
            Ok(None) => {}
            Err(error) => warn(&path, error, warnings),
        }
        Self::compile_text(BUNDLED_RULES, directory)
    }

    pub fn for_recipe(
        directory: &Path,
        recipe: &Recipe,
    ) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let rules = &recipe.adblock;
        if rules.extra_block.is_empty() && rules.hide.is_empty() {
            return Ok(None);
        }
        let mut text = String::new();
        for rule in &rules.extra_block {
            if rule.contains(['\n', '\r']) || rule.trim().is_empty() {
                return Err("Each block rule must be one nonempty line".into());
            }
            let rule = rule.trim();
            if rule.starts_with("@@") {
                return Err("Extra block rules must block requests".into());
            }
            if rule.contains('.')
                && rule
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
            {
                text.push_str(&format!("||{rule}^\n"));
            } else {
                text.push_str(rule);
                text.push('\n');
            }
        }
        for selector in &rules.hide {
            if selector.contains(['\n', '\r']) || selector.trim().is_empty() {
                return Err("Each hide selector must be one nonempty line".into());
            }
            text.push_str("##");
            text.push_str(selector);
            text.push('\n');
        }
        let directory = directory.join("site").join(&recipe.id);
        Self::compile_text_with_id(&text, &directory, &format!("site-{}", recipe.id)).map(Some)
    }

    fn compile_text(text: &str, directory: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        Self::compile_text_with_id(text, directory, "mediadesk")
    }

    fn compile_text_with_id(
        text: &str,
        directory: &Path,
        id: &str,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let mut set = FilterSet::new(true);
        set.add_filter_list(text, Default::default());
        let (mut rules, _) = set
            .into_content_blocking()
            .map_err(|_| "Cannot translate content filters")?;
        // WebKit applies the converter's first-party document exception to styles too.
        // Place cosmetic actions after that exception so they still style the document.
        rules.sort_by_key(|rule| {
            rule.action.typ == adblock::content_blocking::CbType::CssDisplayNone
        });
        let json = serde_json::to_vec(&rules)?;
        fs::create_dir_all(directory)?;
        let path = CString::new(directory.as_os_str().as_bytes())?;
        let id = CString::new(id)?;
        let mut error = ptr::null_mut();
        let filter = unsafe {
            mediadesk_compile(
                path.as_ptr(),
                id.as_ptr(),
                json.as_ptr(),
                json.len(),
                &mut error,
            )
        };
        if !error.is_null() {
            let error: glib::Error = unsafe { from_glib_full(error) };
            return Err(error.into());
        }
        Ok(Self(
            NonNull::new(filter).ok_or("WebKit returned an empty filter")?,
        ))
    }
    pub fn attach(&self, view: &webkit2gtk::WebView) {
        let manager: UserContentManager = view
            .user_content_manager()
            .expect("WebView content manager");
        unsafe {
            webkit_user_content_manager_add_filter(manager.to_glib_none().0, self.0.as_ptr())
        };
    }
}
