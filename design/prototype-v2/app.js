/* ==========================================================================
   llm-router admin · app.js — prototype glue (HYP-416)

   The real `src/static/app.js` from HYP-417 is this file minus the `mock`
   block: the single place that owns interaction state. Templates carry `data-*`
   and `hx-*` attributes only — never `onclick` / `onsubmit` / `onchange`
   (`docs/ui-v2.md §3`, gated by `scripts/ci/class-rules.mjs`).

   What it owns, and nothing else:
     1. `[data-confirm]` → Bootstrap modal, not `window.confirm()`.
     2. `HX-Trigger` event → the page's single flash region.
     3. dialog open/close around an htmx partial swap + focus restore.
     4. prototype only: `mock` htmx extension replays canned fragments from
        `<template id="mock:…">` so the page is clickable with no server.
   ========================================================================== */
(function () {
  'use strict';

  var log = { count: 0, lines: [] };

  /* ---------------------------------------------------- 1. confirm modal */
  // Two entry points, one dialog:
  //   * a plain form with `data-confirm` → intercept `submit`; on accept, submit;
  //   * a button with `data-confirm` + `hx-post` → intercept `click`; on accept,
  //     fire the custom `confirmed` event the button declares in `hx-trigger`.
  // Either way `window.confirm()` never runs, so the page keeps its scroll,
  // its focus and its state behind the overlay.
  document.addEventListener('submit', function (event) {
    var form = event.target;
    if (!(form instanceof HTMLFormElement)) return;
    var message = form.getAttribute('data-confirm');
    if (!message) return;
    if (form.dataset.confirmed === '1') {           // second pass: let it go
      delete form.dataset.confirmed;
      return;
    }
    event.preventDefault();
    askConfirm(message, function () {
      form.dataset.confirmed = '1';
      if (form.hasAttribute('hx-post')) {
        window.htmx.trigger(form, 'confirmed');     // hx-trigger="confirmed"
        delete form.dataset.confirmed;
      } else {
        form.submit();
      }
    });
  });

  document.addEventListener('click', function (event) {
    var elt = event.target.closest('[data-confirm]');
    if (!elt || elt.tagName === 'FORM') return;     // forms go through submit
    if (!elt.hasAttribute('hx-post')) return;
    event.preventDefault();
    askConfirm(elt.getAttribute('data-confirm'), function () {
      window.htmx.trigger(elt, 'confirmed');
    });
  });

  function askConfirm(message, onAccept) {
    var dialog = document.getElementById('confirm-dialog');
    if (!dialog) return onAccept();
    dialog.querySelector('[data-confirm-text]').textContent = message;
    var accept = dialog.querySelector('[data-confirm-accept]');
    var once = function () {
      accept.removeEventListener('click', once);
      onAccept();
    };
    accept.addEventListener('click', once);
    window.bootstrap.Modal.getOrCreateInstance(dialog).show();
  }

  /* --------------------------------------------------- 2. flash region */
  document.body.addEventListener('htmx:afterRequest', function (event) {
    log.count += 1;
    log.lines.push(event.detail.elt.getAttribute('hx-post') ||
                   event.detail.elt.getAttribute('hx-get') || '(form)');
    var region = document.querySelector('[data-request-log]');
    if (region) {
      region.textContent = 'request: ' + log.count + ' · ' + log.lines[log.lines.length - 1];
      region.setAttribute('data-requests', String(log.count));
    }
  });

  // The region of the block the action happened on, never a global one: a flash
  // that lands outside the viewport is the same as no flash. Resolve it BEFORE
  // any swap, because `outerHTML` detaches the element that was clicked.
  function flashRegion(origin) {
    var scope = origin && origin.closest ? (origin.closest('.card') || origin.closest('section')) : null;
    return (scope && scope.querySelector('[data-flash-region]')) ||
           document.querySelector('[data-flash-region]');
  }

  // `data-flash` / `hx-flash` on the element or anywhere inside it.
  function messageIn(root) {
    if (!root) return null;
    var self = root.getAttribute &&
               (root.getAttribute('hx-flash') || root.getAttribute('data-flash'));
    if (self) return self;
    var inner = root.querySelector && root.querySelector('[hx-flash],[data-flash]');
    return inner && (inner.getAttribute('hx-flash') || inner.getAttribute('data-flash'));
  }

  function flash(region, text, level) {
    if (!region) return;
    region.innerHTML = '';
    if (!text) return;
    var alert = document.createElement('div');
    alert.className = 'alert alert-' + (level || 'success') + ' d-flex align-items-center gap-2 mb-3';
    alert.setAttribute('role', level === 'danger' ? 'alert' : 'status');
    alert.textContent = text;
    region.appendChild(alert);
  }
  window.lrFlash = flash;

  /* ------------------------------------------- 3. dialog swap lifecycle */
  document.body.addEventListener('htmx:afterSwap', function (event) {
    var target = event.detail.target;
    if (!target) return;

    // Focus follows the element through the swap. Without this, a replaced
    // button drops focus to <body> and the next Tab starts at the top of the
    // page — one of the ways the old UI "went haywire".
    // The clicked element may be the form wrapping the button (htmx reports the
    // form), so the id can also come from the markup that just replaced it.
    var wanted = event.detail.elt && event.detail.elt.getAttribute('data-focus-id');
    if (!wanted) {
      var inNew = (target.matches && target.matches('[data-focus-id]') && target) ||
                  (target.querySelector && target.querySelector('[data-focus-id]'));
      wanted = inNew && inNew.getAttribute('data-focus-id');
    }
    if (wanted) {
      var next = document.querySelector('[data-focus-id="' + wanted + '"]');
      if (next) next.focus();
    }

    var dialog = target.closest('.modal');
    if (!dialog || dialog.classList.contains('show')) return;
    // Content is in place first, then the modal opens: opening before the swap
    // is what made the dialog flicker in the old UI.
    window.bootstrap.Modal.getOrCreateInstance(dialog).show();
  });

  /* ======================================================================
     4. prototype only — no server, no network.
     ====================================================================== */
  window.htmx.defineExtension('mock', {
    onEvent: function (name, event) {
      if (name !== 'htmx:beforeRequest') return true;
      var elt = event.detail.elt;
      var key = elt.getAttribute('hx-post') || elt.getAttribute('hx-get');
      var tpl = key && document.querySelector('template[data-mock="' + key + '"]');
      var pendingRegion = flashRegion(elt);   // before the swap detaches elt
      if (!tpl) {
        // Prototype has no canned answer for this route: swallow the click so the
        // page never tries a real request over file:// and never leaves the
        // screen. The real build posts to the server here.
        event.preventDefault();
        event.detail.shouldSwap = false;
        flash(pendingRegion, 'Prototype: hành động này chưa có fragment mock — bản thật post lên server.', 'secondary');
        return false;
      }
      event.preventDefault();
      event.detail.shouldSwap = false;

      var target = elt.getAttribute('hx-target');
      var node = target ? document.querySelector(target) : elt.parentElement;
      if (!node) return false;

      var swap = elt.getAttribute('hx-swap') || 'innerHTML';

      // `/…/{id}/archive` inside a table: the server answers with the table minus
      // THAT row. A canned per-URL fragment cannot do that once the pool has
      // changed, so build the answer from what is on screen — otherwise
      // "add a key, then archive one" would silently drop two.
      var row = elt.closest ? elt.closest('tr') : null;
      var html;
      if (row && /\/archive$/.test(key) && row.parentElement) {
        var copy = node.cloneNode(true);
        var index = Array.prototype.indexOf.call(row.parentElement.children, row);
        var rows = copy.querySelectorAll('tbody tr');
        if (rows[index]) rows[index].remove();
        html = copy.outerHTML;
      } else {
        html = tpl.innerHTML;
      }
      if (swap === 'outerHTML') {
        node.outerHTML = html;
        node = document.querySelector(target);
      } else if (swap === 'beforeend') {
        node.insertAdjacentHTML('beforeend', html);
      } else {
        node.innerHTML = html;
      }
      // htmx never saw this markup, so wire it by hand — the real swap does it
      // for us. Without this a second click would land on a dead element.
      try { window.htmx.process(node); } catch (e) { /* jsdom has no usable XPath */ }

      log.count += 1;
      log.lines.push(key);
      var region = document.querySelector('[data-request-log]');
      if (region) {
        region.textContent = 'request: ' + log.count + ' · ' + key;
        region.setAttribute('data-requests', String(log.count));
      }
      document.body.dispatchEvent(new CustomEvent('htmx:afterSwap', {
        detail: { target: node, elt: elt }
      }));
      // The message belongs to the state we just rendered, so it is read from
      // the new markup first — the element that was clicked is already gone.
      // flash: from the swapped markup, else the clicked element, else the
      // canned template (the table case above rebuilds the markup itself).
      var trigger = messageIn(node) || messageIn(elt) ||
                    tpl.content.querySelector('[data-flash],[hx-flash]');
      if (trigger && trigger.getAttribute) {
        trigger = trigger.getAttribute('hx-flash') || trigger.getAttribute('data-flash');
      }
      if (trigger) flash(pendingRegion, trigger, 'success');
      return false;
    }
  });
})();
