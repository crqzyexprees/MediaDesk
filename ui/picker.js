return await new Promise(resolve => {
    const banner = document.createElement('div');
    banner.setAttribute('role', 'status');
    banner.style.cssText = 'position:fixed;bottom:16px;left:16px;z-index:2147483647;background:#182625;color:white;padding:12px;border-radius:6px;pointer-events:none;font:16px sans-serif';
    document.body.append(banner);
    const prompts = ['Choose a media card', 'Choose its title', 'Choose its thumbnail'];
    let stage = 0;
    let card, title, previous;
    function paint(element) {
        if (previous) previous.style.outline = previous.savedOutline;
        previous = element;
        if (element) {
            element.savedOutline = element.style.outline;
            element.style.outline = '3px solid #2fbf83';
        }
    }
    function stop(result) {
        clearTimeout(timeout);
        paint(null);
        banner.remove();
        for (const [type, fn] of [['mouseover', hover], ['click', clicked], ['keydown', key]]) {
            document.removeEventListener(type, fn, true);
        }
        resolve(result);
    }
    function key(event) {
        if (event.key === 'Escape') {
            event.stopImmediatePropagation();
            stop(false);
        }
    }
    function cardOf(el) {
        return el.closest('article,li,[data-id],[data-video-id],a[href]') || el;
    }
    function pathWithin(parent, element) {
        const parts = [];
        for (let node = element; node && node !== parent; node = node.parentElement) {
            const tag = node.localName;
            let pos = 1;
            for (let prior = node.previousElementSibling; prior; prior = prior.previousElementSibling) {
                if (prior.localName === tag) pos += 1;
            }
            parts.unshift(tag + ':nth-of-type(' + pos + ')');
        }
        return parts.length ? ':scope > ' + parts.join(' > ') : '';
    }
    function cardSelector(el) {
        for (const attribute of ['data-video-id', 'data-id']) {
            if (el.hasAttribute(attribute)) return el.localName + '[' + attribute + ']';
        }
        const candidates = Array.from(el.classList).filter(c => !/[a-z]+-[a-z0-9]{6,}/i.test(c));
        for (const name of candidates) {
            const selector = el.localName + '.' + CSS.escape(name);
            if (document.querySelectorAll(selector).length > 1) return selector;
        }
        return el.localName;
    }
    function hover(event) {
        if (!(event.target instanceof HTMLElement)) return;
        const el = stage === 0 ? cardOf(event.target) : event.target;
        if (!stage || card.contains(el)) paint(el);
    }
    function clicked(event) {
        if (!(event.target instanceof HTMLElement)) return;
        event.preventDefault();
        event.stopImmediatePropagation();
        if (!stage) card = cardOf(event.target);
        else if (!card.contains(event.target)) return;
        else if (stage === 1) title = pathWithin(card, event.target);
        else {
            const thumb = pathWithin(card, event.target);
            stop({card:cardSelector(card), title, thumb});
            return;
        }
        stage++;
        banner.textContent = prompts[stage] + ' · Esc to cancel';
    }
    banner.textContent = prompts[stage] + ' · Esc to cancel';
    document.addEventListener('mouseover', hover, true);
    document.addEventListener('click', clicked, true);
    document.addEventListener('keydown', key, true);
    const timeout = setTimeout(() => stop(null), fixture ? 1500 : 60000);
    if (fixture) {
        for (const id of ['picker-card', 'picker-title', 'picker-thumb']) {
            document.getElementById(id)?.click();
        }
    }
});
