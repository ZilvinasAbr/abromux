// Vimium-style keyboard navigation and link hints for AbroMux's built-in browser.
(() => {
  if (window !== window.top || window.__abromuxVimium) return;
  Object.defineProperty(window, '__abromuxVimium', { value: true, enumerable: false });

  const HINT_CHARS = 'sadfjklewcmpgh';
  const SCROLL_STEP = 60;

  let insertMode = false;
  let hintState = null; // { mode: 'click'|'newTab'|'yank', hints: [...], typed: '' }
  let helpOpen = false;
  let keyBuffer = '';
  let countBuffer = '';
  let bufferTimer = 0;
  let hudTimer = 0;

  // ---- Shadow DOM UI -----------------------------------------------------
  let shadow = null;
  let hintLayer = null;
  let hudEl = null;
  let helpEl = null;

  function ensureUI() {
    if (shadow) return;
    const host = document.createElement('div');
    host.id = 'abromux-vimium-host';
    host.style.cssText = 'position:fixed;inset:0;pointer-events:none;z-index:2147483647;';
    shadow = host.attachShadow({ mode: 'open' });

    const style = document.createElement('style');
    style.textContent = `
      :host { all: initial; }
      .hints {
        position: fixed;
        inset: 0;
        pointer-events: none;
      }
      .hint {
        position: fixed;
        background: linear-gradient(to bottom, #FFF785, #FFC542);
        border: 1px solid #C38A22;
        border-radius: 3px;
        box-shadow: 0 2px 4px rgba(0, 0, 0, 0.32);
        color: #1A1A1A;
        font: 700 11px/1.15 -apple-system, BlinkMacSystemFont, ui-monospace, SFMono-Regular, Menlo, monospace;
        padding: 1px 4px;
        text-transform: uppercase;
        letter-spacing: 0.03em;
        white-space: nowrap;
        z-index: 2147483647;
      }
      .hint-matched {
        color: #9A6E12;
        opacity: 0.5;
      }
      .hud {
        position: fixed;
        right: 12px;
        bottom: 12px;
        background: rgba(24, 24, 28, 0.92);
        color: #F4F4F5;
        border: 1px solid rgba(255, 255, 255, 0.14);
        border-radius: 6px;
        padding: 4px 10px;
        font: 500 12px/1.4 -apple-system, BlinkMacSystemFont, ui-monospace, SFMono-Regular, Menlo, monospace;
        box-shadow: 0 4px 14px rgba(0, 0, 0, 0.35);
        display: none;
        max-width: 360px;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
        pointer-events: none;
      }
      .help-backdrop {
        position: fixed;
        inset: 0;
        background: rgba(0, 0, 0, 0.45);
        backdrop-filter: blur(4px);
        display: none;
        align-items: center;
        justify-content: center;
        pointer-events: auto;
      }
      .help-dialog {
        background: #18181B;
        color: #F4F4F5;
        border: 1px solid rgba(255, 255, 255, 0.14);
        border-radius: 10px;
        box-shadow: 0 18px 48px rgba(0, 0, 0, 0.55);
        width: min(720px, 90vw);
        max-height: 82vh;
        overflow-y: auto;
        padding: 18px 22px;
        font: 400 13px/1.45 -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
      }
      .help-header {
        display: flex;
        align-items: center;
        justify-content: space-between;
        margin-bottom: 14px;
        padding-bottom: 10px;
        border-bottom: 1px solid rgba(255, 255, 255, 0.1);
      }
      .help-title {
        font-size: 15px;
        font-weight: 600;
        color: #FFFFFF;
      }
      .help-close {
        color: #A1A1AA;
        font-size: 12px;
      }
      .help-grid {
        display: grid;
        grid-template-columns: repeat(2, minmax(0, 1fr));
        gap: 16px 24px;
      }
      .help-section h3 {
        margin: 0 0 8px 0;
        font-size: 11px;
        font-weight: 600;
        text-transform: uppercase;
        letter-spacing: 0.06em;
        color: #A1A1AA;
      }
      .help-row {
        display: flex;
        align-items: baseline;
        gap: 10px;
        margin-bottom: 5px;
      }
      .help-keys {
        min-width: 78px;
        text-align: right;
        font: 600 11px/1.3 ui-monospace, SFMono-Regular, Menlo, monospace;
        color: #FACC15;
        flex-shrink: 0;
      }
      .help-desc {
        color: #E4E4E7;
        font-size: 12.5px;
      }
    `;

    hintLayer = document.createElement('div');
    hintLayer.className = 'hints';

    hudEl = document.createElement('div');
    hudEl.className = 'hud';

    helpEl = document.createElement('div');
    helpEl.className = 'help-backdrop';
    helpEl.innerHTML = buildHelpHTML();
    helpEl.addEventListener('click', (e) => {
      if (e.target === helpEl) closeHelp();
    });

    shadow.append(style, hintLayer, hudEl, helpEl);
    (document.documentElement || document.body).appendChild(host);
  }

  function buildHelpHTML() {
    const sections = [
      ['Scrolling', [
        ['j / k', 'Scroll down / up'],
        ['h / l', 'Scroll left / right'],
        ['d / u', 'Scroll half page down / up'],
        ['gg / G', 'Scroll to top / bottom'],
        ['0 / $', 'Scroll to far left / right'],
      ]],
      ['Link Hints & Inputs', [
        ['f', 'Open link / click element'],
        ['F', 'Open link in new tab'],
        ['yf', 'Copy link URL'],
        ['gi', 'Focus first text input'],
        ['i / Esc', 'Enter / exit Insert mode'],
      ]],
      ['Navigation & History', [
        ['H / L', 'Go back / forward'],
        ['r / R', 'Reload page'],
        ['gu / gU', 'Go up one path / to root'],
        ['yy', 'Copy current URL'],
        ['p / P', 'Open clipboard URL (here / new tab)'],
      ]],
      ['Tabs, Find & Zoom', [
        ['o / O', 'Focus address bar / new tab & address'],
        ['t / x', 'New tab / close tab'],
        ['J / K', 'Previous / next tab'],
        ['yt', 'Duplicate current tab'],
        ['/ / n / N', 'Find in page / next / previous'],
        ['zi / zo / zz', 'Zoom in / out / reset'],
        ['?', 'Toggle this help'],
      ]],
    ];
    const cols = sections.map(([title, rows]) => {
      const items = rows.map(([k, d]) =>
        `<div class="help-row"><span class="help-keys">${k}</span><span class="help-desc">${d}</span></div>`
      ).join('');
      return `<div class="help-section"><h3>${title}</h3>${items}</div>`;
    }).join('');
    return `
      <div class="help-dialog" role="dialog" aria-label="Vimium shortcuts">
        <div class="help-header">
          <span class="help-title">Vimium Shortcuts</span>
          <span class="help-close">Press Esc or ? to close</span>
        </div>
        <div class="help-grid">${cols}</div>
      </div>
    `;
  }

  function showHUD(text, durationMs = 0) {
    ensureUI();
    clearTimeout(hudTimer);
    if (!text) {
      if (insertMode) {
        hudEl.textContent = '-- INSERT --';
        hudEl.style.display = 'block';
      } else {
        hudEl.style.display = 'none';
      }
      return;
    }
    hudEl.textContent = text;
    hudEl.style.display = 'block';
    if (durationMs > 0) {
      hudTimer = setTimeout(() => showHUD(''), durationMs);
    }
  }

  function openHelp() {
    ensureUI();
    helpOpen = true;
    helpEl.style.display = 'flex';
  }

  function closeHelp() {
    if (!helpEl) return;
    helpOpen = false;
    helpEl.style.display = 'none';
  }

  // ---- IPC to AbroMux ----------------------------------------------------
  function postVimium(payload) {
    try {
      if (window.ipc && typeof window.ipc.postMessage === 'function') {
        window.ipc.postMessage(JSON.stringify({ vimium: payload }));
      }
    } catch (_) {}
  }

  function postOpenTab(url, focus = true) {
    try {
      if (window.ipc && typeof window.ipc.postMessage === 'function') {
        window.ipc.postMessage(JSON.stringify({ openTab: url, focus }));
      }
    } catch (_) {}
  }

  // ---- Editable Detection ------------------------------------------------
  const NON_TEXT_INPUTS = new Set([
    'button', 'submit', 'reset', 'checkbox', 'radio', 'file', 'image', 'range', 'color', 'hidden',
  ]);

  function deepActiveElement() {
    let el = document.activeElement;
    while (el && el.shadowRoot && el.shadowRoot.activeElement) {
      el = el.shadowRoot.activeElement;
    }
    return el;
  }

  function isEditable(el) {
    if (!el || el === document.body || el === document.documentElement) return false;
    if (el.isContentEditable) return true;
    const tag = el.tagName;
    if (tag === 'TEXTAREA' || tag === 'SELECT') return true;
    if (tag === 'INPUT') {
      const type = (el.type || 'text').toLowerCase();
      return !NON_TEXT_INPUTS.has(type);
    }
    const role = el.getAttribute && el.getAttribute('role');
    if (role === 'textbox' || role === 'searchbox' || role === 'combobox') return true;
    return false;
  }

  // ---- Scrolling ---------------------------------------------------------
  function canScroll(el, dx, dy) {
    if (!el) return false;
    if (dy > 0) return el.scrollTop + el.clientHeight < el.scrollHeight - 1;
    if (dy < 0) return el.scrollTop > 0;
    if (dx > 0) return el.scrollLeft + el.clientWidth < el.scrollWidth - 1;
    if (dx < 0) return el.scrollLeft > 0;
    return false;
  }

  function findScrollTarget(dx, dy) {
    let el = deepActiveElement();
    if (!el || el === document.body || el === document.documentElement) {
      el = document.elementFromPoint(window.innerWidth / 2, window.innerHeight / 2);
    }
    while (el && el !== document.documentElement && el !== document.body) {
      if (el.nodeType === 1) {
        const style = getComputedStyle(el);
        const oy = style.overflowY;
        const ox = style.overflowX;
        const yScrollable = (oy === 'auto' || oy === 'scroll' || oy === 'overlay') && el.scrollHeight > el.clientHeight + 1;
        const xScrollable = (ox === 'auto' || ox === 'scroll' || ox === 'overlay') && el.scrollWidth > el.clientWidth + 1;
        if ((dy !== 0 && yScrollable && canScroll(el, 0, dy)) ||
            (dx !== 0 && xScrollable && canScroll(el, dx, 0))) {
          return el;
        }
      }
      el = el.parentElement || (el.getRootNode && el.getRootNode().host) || null;
    }
    return document.scrollingElement || document.documentElement || document.body;
  }

  function scrollBy(dx, dy, smooth = false) {
    const target = findScrollTarget(dx, dy);
    if (!target) return;
    if (target === document.scrollingElement || target === document.documentElement || target === document.body) {
      window.scrollBy({ left: dx, top: dy, behavior: smooth ? 'smooth' : 'auto' });
    } else {
      target.scrollBy({ left: dx, top: dy, behavior: smooth ? 'smooth' : 'auto' });
    }
  }

  function scrollToEdge(axis, end) {
    const dx = axis === 'x' ? (end ? 1 : -1) : 0;
    const dy = axis === 'y' ? (end ? 1 : -1) : 0;
    const target = findScrollTarget(dx, dy);
    if (!target) return;
    if (axis === 'y') {
      const top = end ? target.scrollHeight : 0;
      if (target === document.scrollingElement || target === document.documentElement || target === document.body) {
        window.scrollTo({ top, behavior: 'smooth' });
      } else {
        target.scrollTo({ top, behavior: 'smooth' });
      }
    } else {
      const left = end ? target.scrollWidth : 0;
      if (target === document.scrollingElement || target === document.documentElement || target === document.body) {
        window.scrollTo({ left, behavior: 'smooth' });
      } else {
        target.scrollTo({ left, behavior: 'smooth' });
      }
    }
  }

  // ---- Link Hints --------------------------------------------------------
  const CLICKABLE_SELECTOR = [
    'a[href]',
    'area[href]',
    'button',
    'input:not([type="hidden"])',
    'select',
    'textarea',
    'summary',
    '[role="button"]',
    '[role="link"]',
    '[role="menuitem"]',
    '[role="menuitemcheckbox"]',
    '[role="menuitemradio"]',
    '[role="option"]',
    '[role="radio"]',
    '[role="checkbox"]',
    '[role="switch"]',
    '[role="tab"]',
    '[role="treeitem"]',
    '[onclick]',
    '[tabindex]:not([tabindex="-1"])',
    '[contenteditable=""]',
    '[contenteditable="true"]',
    '[contenteditable="plaintext-only"]',
    'label[for]',
  ].join(',');

  function generateHintStrings(count, chars) {
    if (count <= 0) return [];
    let hints = [''];
    while (hints.length < count || hints[0] === '') {
      const prefix = hints.shift();
      for (let i = 0; i < chars.length; i++) {
        hints.push(prefix + chars[i]);
      }
    }
    return hints.slice(0, count);
  }

  function isVisibleRect(rect, vw, vh) {
    if (rect.width < 2 || rect.height < 2) return false;
    if (rect.bottom <= 0 || rect.top >= vh || rect.right <= 0 || rect.left >= vw) return false;
    return true;
  }

  function collectHintTargets() {
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const results = [];
    const seen = new Set();

    function walk(root, ox, oy) {
      const els = root.querySelectorAll(CLICKABLE_SELECTOR);
      for (const el of els) {
        if (seen.has(el)) continue;
        if (el.disabled || el.getAttribute('aria-disabled') === 'true') continue;
        const style = getComputedStyle(el);
        if (style.display === 'none' || style.visibility === 'hidden' || style.opacity === '0') continue;
        const r = el.getBoundingClientRect();
        const rect = {
          left: r.left + ox,
          top: r.top + oy,
          right: r.right + ox,
          bottom: r.bottom + oy,
          width: r.width,
          height: r.height,
        };
        if (!isVisibleRect(rect, vw, vh)) continue;
        seen.add(el);
        results.push({ el, rect });
      }

      // Traverse open shadow roots and same-origin iframes
      const all = root.querySelectorAll('*');
      for (const node of all) {
        if (node.shadowRoot) {
          walk(node.shadowRoot, ox, oy);
        }
        if (node.tagName === 'IFRAME') {
          try {
            const doc = node.contentDocument;
            if (doc && doc.documentElement) {
              const fr = node.getBoundingClientRect();
              if (isVisibleRect(fr, vw, vh)) {
                walk(doc, ox + fr.left, oy + fr.top);
              }
            }
          } catch (_) {
            // Cross-origin iframe; ignore.
          }
        }
      }
    }

    walk(document, 0, 0);

    // Sort top-to-bottom, left-to-right
    results.sort((a, b) => (a.rect.top - b.rect.top) || (a.rect.left - b.rect.left));
    return results;
  }

  function activateHint(target, mode) {
    const el = target.el;
    const anchor = el.closest ? el.closest('a[href]') : null;
    const href = anchor ? (typeof anchor.href === 'string' ? anchor.href : anchor.href?.baseVal) : null;

    if (mode === 'yank') {
      const url = href || el.getAttribute('href') || '';
      if (url) {
        copyText(url);
        showHUD(`Copied ${url}`, 1800);
      } else {
        showHUD('No link URL to copy', 1400);
      }
      return;
    }

    if (mode === 'newTab' && href && /^https?:/i.test(href)) {
      postOpenTab(href, true);
      return;
    }

    if (isEditable(el)) {
      el.focus();
      if (typeof el.setSelectionRange === 'function' && el.value != null) {
        const len = el.value.length;
        try { el.setSelectionRange(len, len); } catch (_) {}
      }
      return;
    }

    el.focus({ preventScroll: true });
    const opts = { bubbles: true, cancelable: true, view: el.ownerDocument.defaultView || window };
    el.dispatchEvent(new MouseEvent('mousedown', opts));
    el.dispatchEvent(new MouseEvent('mouseup', opts));
    if (typeof el.click === 'function') {
      el.click();
    } else {
      el.dispatchEvent(new MouseEvent('click', opts));
    }
  }

  function renderHints() {
    if (!hintState || !hintLayer) return;
    hintLayer.textContent = '';
    const typed = hintState.typed;
    for (const h of hintState.hints) {
      if (!h.code.startsWith(typed)) {
        h.badge.style.display = 'none';
        continue;
      }
      h.badge.style.display = 'block';
      const matched = h.code.slice(0, typed.length);
      const rest = h.code.slice(typed.length);
      h.badge.innerHTML = `<span class="hint-matched">${matched}</span>${rest}`;
      hintLayer.appendChild(h.badge);
    }
  }

  function startHints(mode) {
    clearHints();
    const targets = collectHintTargets();
    if (targets.length === 0) {
      showHUD('No clickable elements visible', 1200);
      return;
    }
    ensureUI();
    const codes = generateHintStrings(targets.length, HINT_CHARS);
    const hints = targets.map((t, i) => {
      const badge = document.createElement('div');
      badge.className = 'hint';
      const left = Math.max(2, Math.min(window.innerWidth - 28, Math.round(t.rect.left)));
      const top = Math.max(2, Math.min(window.innerHeight - 18, Math.round(t.rect.top)));
      badge.style.left = `${left}px`;
      badge.style.top = `${top}px`;
      return { code: codes[i], target: t, badge };
    });
    hintState = { mode, hints, typed: '' };
    renderHints();
  }

  function clearHints() {
    hintState = null;
    if (hintLayer) hintLayer.textContent = '';
  }

  function handleHintKey(e) {
    if (e.key === 'Escape') {
      clearHints();
      return true;
    }
    if (e.key === 'Backspace' || e.key === 'Delete') {
      if (hintState.typed.length > 0) {
        hintState.typed = hintState.typed.slice(0, -1);
        renderHints();
      } else {
        clearHints();
      }
      return true;
    }
    if (e.key.length !== 1 || e.ctrlKey || e.metaKey || e.altKey) return true;
    const ch = e.key.toLowerCase();
    const next = hintState.typed + ch;
    const matches = hintState.hints.filter((h) => h.code.startsWith(next));
    if (matches.length === 0) {
      clearHints();
      return true;
    }
    if (matches.length === 1 && matches[0].code === next) {
      const mode = hintState.mode;
      const target = matches[0].target;
      clearHints();
      activateHint(target, mode);
      return true;
    }
    hintState.typed = next;
    renderHints();
    return true;
  }

  // ---- Helpers -----------------------------------------------------------
  function copyText(text) {
    postVimium({ action: 'copy', text });
    if (navigator.clipboard && navigator.clipboard.writeText) {
      navigator.clipboard.writeText(text).catch(() => {});
    }
  }

  function focusFirstInput() {
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const inputs = document.querySelectorAll('input, textarea, [contenteditable="true"], [contenteditable=""]');
    for (const el of inputs) {
      if (!isEditable(el) || el.disabled) continue;
      const style = getComputedStyle(el);
      if (style.display === 'none' || style.visibility === 'hidden') continue;
      const r = el.getBoundingClientRect();
      if (r.width > 0 && r.height > 0 && r.bottom > 0 && r.top < vh && r.right > 0 && r.left < vw) {
        el.focus();
        return;
      }
    }
    showHUD('No visible text input found', 1200);
  }

  function goUpUrl(toRoot) {
    try {
      const u = new URL(location.href);
      if (toRoot) {
        location.href = u.origin + '/';
        return;
      }
      if (u.hash) {
        u.hash = '';
        location.href = u.href;
        return;
      }
      if (u.search) {
        u.search = '';
        location.href = u.href;
        return;
      }
      const parts = u.pathname.split('/').filter(Boolean);
      if (parts.length > 0) {
        parts.pop();
        u.pathname = '/' + parts.join('/');
        location.href = u.href;
      }
    } catch (_) {}
  }

  function resetBuffers() {
    keyBuffer = '';
    countBuffer = '';
    clearTimeout(bufferTimer);
  }

  function scheduleBufferReset() {
    clearTimeout(bufferTimer);
    bufferTimer = setTimeout(() => {
      resetBuffers();
      showHUD('');
    }, 1500);
  }

  // ---- Keydown Handler ---------------------------------------------------
  window.addEventListener('keydown', (e) => {
    if (e.isComposing) return;

    // Never intercept OS/app ⌘ shortcuts or Alt shortcuts.
    if (e.metaKey || e.altKey) return;

    // Help modal
    if (helpOpen) {
      if (e.key === 'Escape' || e.key === '?') {
        e.preventDefault();
        e.stopImmediatePropagation();
        closeHelp();
      }
      return;
    }

    // Link hints active
    if (hintState) {
      e.preventDefault();
      e.stopImmediatePropagation();
      handleHintKey(e);
      return;
    }

    const active = deepActiveElement();
    const editing = isEditable(active);

    // Escape always exits Insert mode / blurs inputs / clears buffers.
    if (e.key === 'Escape') {
      if (insertMode) {
        e.preventDefault();
        e.stopImmediatePropagation();
        insertMode = false;
        showHUD('');
        return;
      }
      if (editing) {
        e.preventDefault();
        e.stopImmediatePropagation();
        active.blur();
        return;
      }
      if (keyBuffer || countBuffer) {
        e.preventDefault();
        e.stopImmediatePropagation();
        resetBuffers();
        showHUD('');
        return;
      }
      window.getSelection()?.removeAllRanges();
      return;
    }

    if (insertMode || editing) return;

    // Ctrl shortcuts
    if (e.ctrlKey) {
      if (e.key === 'd' || e.key === 'D') {
        e.preventDefault();
        e.stopImmediatePropagation();
        scrollBy(0, Math.round(window.innerHeight * 0.5), true);
      } else if (e.key === 'u' || e.key === 'U') {
        e.preventDefault();
        e.stopImmediatePropagation();
        scrollBy(0, -Math.round(window.innerHeight * 0.5), true);
      } else if (e.key === 'f' || e.key === 'F') {
        e.preventDefault();
        e.stopImmediatePropagation();
        scrollBy(0, Math.round(window.innerHeight * 0.9), true);
      } else if (e.key === 'b' || e.key === 'B') {
        e.preventDefault();
        e.stopImmediatePropagation();
        scrollBy(0, -Math.round(window.innerHeight * 0.9), true);
      }
      return;
    }

    // Ignore bare modifier keys
    if (e.key === 'Shift' || e.key === 'Control' || e.key === 'CapsLock') return;

    const k = e.key;

    // Numeric count prefix (e.g. 5j), except '0' when no count yet (scroll to left edge).
    if (/^[1-9]$/.test(k) || (k === '0' && countBuffer.length > 0)) {
      if (!keyBuffer) {
        e.preventDefault();
        e.stopImmediatePropagation();
        countBuffer += k;
        scheduleBufferReset();
        showHUD(countBuffer);
        return;
      }
    }

    const count = countBuffer ? Math.min(100, parseInt(countBuffer, 10) || 1) : 1;

    // Multi-key sequences
    if (keyBuffer) {
      const seq = keyBuffer + k;
      resetBuffers();
      showHUD('');
      e.preventDefault();
      e.stopImmediatePropagation();

      switch (seq) {
        case 'gg': scrollToEdge('y', false); return;
        case 'gi': focusFirstInput(); return;
        case 'gu': goUpUrl(false); return;
        case 'gU': goUpUrl(true); return;
        case 'gt': postVimium({ action: 'nextTab' }); return;
        case 'gT': postVimium({ action: 'prevTab' }); return;
        case 'yy':
          copyText(location.href);
          showHUD(`Copied ${location.href}`, 1800);
          return;
        case 'yf': startHints('yank'); return;
        case 'yt': postVimium({ action: 'duplicateTab' }); return;
        case 'zi': postVimium({ action: 'zoomIn' }); return;
        case 'zo': postVimium({ action: 'zoomOut' }); return;
        case 'zz': postVimium({ action: 'zoomReset' }); return;
        default: return;
      }
    }

    // Start multi-key prefix
    if (k === 'g' || k === 'y' || k === 'z') {
      e.preventDefault();
      e.stopImmediatePropagation();
      keyBuffer = k;
      scheduleBufferReset();
      showHUD(countBuffer + keyBuffer);
      return;
    }

    let handled = true;
    switch (k) {
      case 'j': scrollBy(0, SCROLL_STEP * count); break;
      case 'k': scrollBy(0, -SCROLL_STEP * count); break;
      case 'h': scrollBy(-SCROLL_STEP * count, 0); break;
      case 'l': scrollBy(SCROLL_STEP * count, 0); break;
      case 'd': scrollBy(0, Math.round(window.innerHeight * 0.5) * count, true); break;
      case 'u': scrollBy(0, -Math.round(window.innerHeight * 0.5) * count, true); break;
      case ' ':
        scrollBy(0, Math.round(window.innerHeight * 0.9) * (e.shiftKey ? -1 : 1), true);
        break;
      case 'G': scrollToEdge('y', true); break;
      case '0':
      case '^': scrollToEdge('x', false); break;
      case '$': scrollToEdge('x', true); break;
      case 'f': startHints('click'); break;
      case 'F': startHints('newTab'); break;
      case 'i':
        insertMode = true;
        showHUD('-- INSERT --');
        break;
      case 'H': postVimium({ action: 'back' }); break;
      case 'L': postVimium({ action: 'forward' }); break;
      case 'r': postVimium({ action: 'reload', bypassCache: false }); break;
      case 'R': postVimium({ action: 'reload', bypassCache: true }); break;
      case 'o': postVimium({ action: 'focusAddress' }); break;
      case 'O': postVimium({ action: 'newTabFocusAddress' }); break;
      case 't': postVimium({ action: 'newTab' }); break;
      case 'x': postVimium({ action: 'closeTab' }); break;
      case 'J': postVimium({ action: 'prevTab' }); break;
      case 'K': postVimium({ action: 'nextTab' }); break;
      case 'p': postVimium({ action: 'openClipboard', newTab: false }); break;
      case 'P': postVimium({ action: 'openClipboard', newTab: true }); break;
      case '/': postVimium({ action: 'find' }); break;
      case 'n': postVimium({ action: 'findNext' }); break;
      case 'N': postVimium({ action: 'findPrev' }); break;
      case '?': openHelp(); break;
      default:
        handled = false;
        break;
    }

    if (handled) {
      e.preventDefault();
      e.stopImmediatePropagation();
      resetBuffers();
      if (k !== 'i' && k !== 'f' && k !== 'F') {
        showHUD('');
      }
    }
  }, true);
})();
