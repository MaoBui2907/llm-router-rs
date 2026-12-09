/* ==========================================================================
   llm-router admin · app.js  (HYP-417, contract from HYP-416 prototype)

   The single place that owns interaction state. Templates carry `data-*` and
   `hx-*` attributes only — never `onclick` / `onsubmit` / `onchange` /
   `style=` (`docs/ui-v2.md §3`, gated by `scripts/ci/ui-gate.mjs`).

   What it owns, and nothing else:

     1. `[data-confirm]` → one Bootstrap modal, never `window.confirm()`.
     2. The page's single flash region (`[data-flash-region]`), fed either by a
        `router:flash` event (the server's `HX-Trigger` header) or by a
        `data-flash` attribute on a swapped fragment.
     3. Focus restore after an htmx swap, and opening a dialog *after* its
        content has been swapped in (never before, never via `hx-trigger="load"`).

   The prototype's `mock` htmx extension (canned fragments over `file://`) is
   deliberately absent: the real server answers these requests.
   ========================================================================== */
(function () {
  'use strict';

  /* ---------------------------------------------------- 1. confirm modal */
  // Two entry points, one dialog:
  //   * a plain form with `data-confirm` → intercept `submit`; on accept, submit;
  //   * a button with `data-confirm` + `hx-post` → intercept `click`; on accept,
  //     fire the custom `confirmed` event the button declares in `hx-trigger`.
  // Either way `window.confirm()` never runs, so the page keeps its scroll, its
  // focus and its state behind the overlay.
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
  // One region per page, rendered by `macros::flash_region()` in the layout, so
  // a swap can never take the region away with it.
  function region() {
    return document.querySelector('[data-flash-region]');
  }

  function flash(text, level) {
    var node = region();
    if (!node) return;
    node.innerHTML = '';
    if (!text) return;
    var alert = document.createElement('div');
    alert.className = 'alert alert-' + (level || 'success') + ' d-flex align-items-center gap-2 mb-3';
    alert.setAttribute('role', level === 'danger' ? 'alert' : 'status');
    alert.textContent = text;
    node.appendChild(alert);
  }
  window.lrFlash = flash;

  // The server's answer to an htmx POST carries
  //   HX-Trigger: {"router:flash":{"text":"…","level":"ok"}}
  // so the message never has to be smuggled through the URL or the markup.
  document.body.addEventListener('router:flash', function (event) {
    var detail = event.detail || {};
    var payload = detail.value || detail;
    flash(payload.text, payload.level);
  });

  /* ------------------------------------------- 3. swap lifecycle (focus) */
  document.body.addEventListener('htmx:afterSwap', function (event) {
    var target = event.detail.target;
    if (!target) return;

    // Focus follows the element through the swap. Without this, a replaced
    // button drops focus to <body> and the next Tab starts at the top of the
    // page — one of the ways the old UI "went haywire".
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

    // A fragment may also carry its own copy: `data-flash` on itself or inside.
    var carried = (target.getAttribute && target.getAttribute('data-flash')) ||
                  (target.querySelector && target.querySelector('[data-flash]') &&
                   target.querySelector('[data-flash]').getAttribute('data-flash'));
    if (carried) flash(carried, 'success');

    var dialog = target.closest('.modal');
    if (!dialog || dialog.classList.contains('show')) return;
    // Content is in place first, then the modal opens: opening before the swap
    // is what made the dialog flicker in the old UI.
    window.bootstrap.Modal.getOrCreateInstance(dialog).show();
  });
})();
