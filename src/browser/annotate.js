// Ringmaster's script in a page: it runs in a content world of its own, so
// the page's scripts can't reach it or the handler it posts to. While
// annotating, it outlines the element under the mouse; a click picks it.
(() => {
  if (window.__ringmaster) return;
  const post = (m) => window.webkit.messageHandlers.ringweb.postMessage(JSON.stringify(m));
  const STYLES = ['display', 'position', 'color', 'background-color', 'font-family',
    'font-size', 'font-weight', 'margin', 'padding', 'border'];
  let on = false;
  let box = null;

  const cut = (s, most) => (s.length > most ? s.slice(0, most) : s);

  const selector = (element) => {
    const parts = [];
    for (let e = element; e && e.nodeType === 1 && parts.length < 8; e = e.parentElement) {
      let part = e.localName;
      if (e.id) {
        parts.unshift(part + '#' + CSS.escape(e.id));
        break;
      }
      part += [...e.classList].slice(0, 2).map((c) => '.' + CSS.escape(c)).join('');
      if (e.parentElement) {
        const same = [...e.parentElement.children].filter((c) => c.localName === e.localName);
        if (same.length > 1) part += ':nth-of-type(' + (same.indexOf(e) + 1) + ')';
      }
      parts.unshift(part);
    }
    return parts.join(' > ');
  };

  // The markup without what was typed or hidden in it, and without code.
  const markup = (element) => {
    const copy = element.cloneNode(true);
    const all = [copy, ...copy.querySelectorAll('*')];
    for (const e of all) {
      if (e.localName === 'script' || e.localName === 'style') e.textContent = '';
      if (e.localName === 'input' || e.localName === 'textarea') {
        e.removeAttribute('value');
        e.textContent = '';
      }
    }
    return cut(copy.outerHTML, 2000);
  };

  const describe = (element) => {
    const rect = element.getBoundingClientRect();
    const css = getComputedStyle(element);
    const field = element.localName === 'input' || element.localName === 'textarea';
    const text = field
      ? element.getAttribute('placeholder') || element.getAttribute('aria-label') || ''
      : element.innerText || element.getAttribute('alt') || element.getAttribute('aria-label') || '';
    return {
      selector: cut(selector(element), 600),
      tag: element.localName,
      text: cut(String(text).trim(), 500),
      width: Math.max(0, Math.round(rect.width)),
      height: Math.max(0, Math.round(rect.height)),
      styles: STYLES.map((name) => [name, cut(css.getPropertyValue(name), 120)]),
      html: markup(element),
    };
  };

  const outline = (element) => {
    if (!box) {
      box = document.createElement('div');
      box.style.cssText = 'position:fixed;pointer-events:none;z-index:2147483647;' +
        'box-sizing:border-box;border:2px solid #d9a520;background:rgba(217,165,32,0.18);' +
        'border-radius:3px;margin:0;padding:0';
    }
    const r = element.getBoundingClientRect();
    box.style.left = r.left + 'px';
    box.style.top = r.top + 'px';
    box.style.width = r.width + 'px';
    box.style.height = r.height + 'px';
    document.documentElement.appendChild(box);
  };

  const set = (value) => {
    on = value;
    if (!on && box) box.remove();
    if (document.documentElement) {
      document.documentElement.style.cursor = on ? 'crosshair' : '';
    }
  };

  const hold = (event) => {
    if (!on) return false;
    event.preventDefault();
    event.stopImmediatePropagation();
    return true;
  };

  window.addEventListener('mousemove', (e) => {
    if (on && e.target instanceof Element && e.target !== box) outline(e.target);
  }, true);
  for (const name of ['pointerdown', 'pointerup', 'mousedown', 'mouseup', 'dblclick',
    'auxclick', 'contextmenu', 'submit']) {
    window.addEventListener(name, hold, true);
  }
  window.addEventListener('click', (e) => {
    // Only the person's own click picks.
    if (!hold(e) || !e.isTrusted || !(e.target instanceof Element)) return;
    const element = describe(e.target);
    set(false);
    post({ kind: 'pick', element });
  }, true);
  window.addEventListener('keydown', (e) => {
    if (e.key !== 'Escape' || !hold(e)) return;
    set(false);
    post({ kind: 'cancel' });
  }, true);

  // Pages that change their address or title without loading.
  let seen = '';
  setInterval(() => {
    const now = location.href + '\n' + document.title;
    if (now !== seen) {
      seen = now;
      post({ kind: 'moved' });
    }
  }, 700);

  window.__ringmaster = { annotate: set };
})();
