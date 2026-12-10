/* ==========================================================================
   llm-router admin · app.js  (HYP-417, contract from HYP-416 prototype)

   The single place that owns interaction state. Templates carry `data-*` and
   `hx-*` attributes only — never `onclick` / `onsubmit` / `onchange` /
   `style=` (`docs/ui-v2.md §3`, gated by `scripts/ci/ui-gate.mjs`).

   What it owns, and nothing else:

     1. `[data-confirm]` → one native `<dialog>` in the top layer, never
        `window.confirm()` and never a Bootstrap `.modal` (a Bootstrap modal
        cannot paint above `#provider-dialog`, which is a modal `<dialog>`).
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
  //     fire the custom `confirmed` event the button declares in `hx-trigger`;
  //   * a submit button with `data-confirm` + `formaction` (the target rows of a
  //     single form post to different URLs) → confirm, then let that exact
  //     submitter go through, keeping its `formaction`/`name`/`value`.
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
    if (elt.dataset.confirmed === '1') {            // second pass: let it go
      delete elt.dataset.confirmed;
      return;
    }
    event.preventDefault();
    askConfirm(elt.getAttribute('data-confirm'), function () {
      if (elt.hasAttribute('hx-post')) {
        window.htmx.trigger(elt, 'confirmed');
        return;
      }
      if (elt.form) {
        // `requestSubmit(elt)` keeps the clicked button as the submitter, so the
        // action really is that button's `formaction` — and the form's own
        // submit listener runs, which is what a plain browser click would do.
        elt.form.requestSubmit(elt);
        return;
      }
      elt.dataset.confirmed = '1';
      elt.click();
    });
  });

  // The confirm is a native `<dialog>` shown with `showModal()`, so it joins the
  // **top layer** — the same layer `#provider-dialog` is in, and stacked above
  // it because it was opened later. That is the whole fix for HYP-420's blocker:
  // a Bootstrap `.modal` (z-index 1055, normal layer) opened from inside the
  // provider dialog was painted *under* it — invisible and unclickable, so a key
  // could not be archived from the dialog at all.
  //
  // One delegated listener, one pending callback: re-opening the dialog must not
  // stack a second `click` handler on the accept button (two accepts would fire
  // the action twice).
  var pendingAccept = null;

  document.addEventListener('click', function (event) {
    var accept = event.target.closest && event.target.closest('[data-confirm-accept]');
    if (!accept) return;
    var dialog = accept.closest('dialog');
    var onAccept = pendingAccept;
    pendingAccept = null;
    // Close the dialog *before* the request, not after it: the browser restores
    // focus to whatever was focused when the dialog opened, and if that element
    // is destroyed by the swap first, the restore lands on <body> and the
    // operator's focus is gone. Closing first means the post-swap focus wins.
    if (dialog && dialog.open) dialog.close();
    if (onAccept) onAccept();
  });

  function askConfirm(message, onAccept) {
    var dialog = document.getElementById('confirm-dialog');
    if (!dialog) return onAccept();
    var text = dialog.querySelector('[data-confirm-text]');
    if (text) text.textContent = message;
    pendingAccept = onAccept;
    if (dialog.open) dialog.close();          // never stack two confirms
    if (typeof dialog.showModal === 'function') {
      dialog.showModal();                     // top layer, above every dialog
    } else {
      dialog.setAttribute('open', '');        // very old engine: still visible
    }
  }

  // Escape and the cancel buttons close the dialog without accepting; drop the
  // pending action so a later accept cannot fire a stale one. `close` is queued,
  // so only clear when the dialog really is closed (a new confirm may already
  // have re-opened it).
  var confirmDialog = document.getElementById('confirm-dialog');
  if (confirmDialog) {
    confirmDialog.addEventListener('close', function () {
      if (!confirmDialog.open) pendingAccept = null;
    });
  }

  /* --------------------------------------------------- 2. flash region */
  // One region per page, rendered by `macros::flash_region()` in the layout, so
  // a swap can never take the region away with it. It is `position-fixed` on
  // purpose: an in-flow banner changes the document height, which moves the
  // page under the operator on a save they did not scroll. Never put it back
  // in the flow.
  function region() {
    return document.querySelector('[data-flash-region]');
  }

  function flash(text, level) {
    var node = region();
    if (!node) return;
    node.innerHTML = '';
    if (!text) return;
    var alert = document.createElement('div');
    alert.className =
      'alert alert-' + (level || 'success') + ' alert-dismissible fade show shadow-sm mb-0';
    alert.setAttribute('role', level === 'danger' ? 'alert' : 'status');
    var body = document.createElement('span');
    body.textContent = text;
    var close = document.createElement('button');
    close.type = 'button';
    close.className = 'btn-close';
    close.setAttribute('data-bs-dismiss', 'alert');
    close.setAttribute('aria-label', 'Đóng');
    alert.append(body, close);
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
    //
    // Three fallbacks, in order, because "the element I was on" can be gone:
    //   1. the same `data-focus-id` in the new markup (settings save: the form is
    //      re-rendered, the button comes back);
    //   2. another focusable `data-focus-id` inside the swapped region (a table
    //      row that survives);
    //   3. the swapped region itself, via `tabindex="-1"` — never `<body>`, or
    //      `Tab` restarts at the top of the page.
    var usable = function (node) {
      return node && node.isConnected && !node.disabled && node.getClientRects().length > 0;
    };
    // An `outerHTML` swap replaces the target itself, so `detail.target` may be
    // the detached old node — focusing it is a silent no-op and the operator ends
    // up on `<body>`. Re-resolve it by id when that happened.
    var region = target;
    if (!region.isConnected && target.id) {
      region = document.getElementById(target.id) || target;
    }
    var wanted = event.detail.elt && event.detail.elt.getAttribute('data-focus-id');
    var next = wanted ? document.querySelector('[data-focus-id="' + wanted + '"]') : null;
    if (!usable(next)) {
      // A disabled button answers `focus()` with silence: the current session's
      // `Thu hồi` is disabled, so picking the first hook in the table would put
      // focus nowhere at all.
      var candidates = region.querySelectorAll('[data-focus-id]');
      next = null;
      for (var i = 0; i < candidates.length; i += 1) {
        if (usable(candidates[i])) {
          next = candidates[i];
          break;
        }
      }
    }
    if (!usable(next) && region.isConnected) {
      region.setAttribute('tabindex', '-1');
      next = region;
    }
    if (usable(next)) next.focus();

    // A fragment may also carry its own copy: `data-flash` on itself or inside.
    var carried = (target.getAttribute && target.getAttribute('data-flash')) ||
                  (target.querySelector && target.querySelector('[data-flash]') &&
                   target.querySelector('[data-flash]').getAttribute('data-flash'));
    if (carried) flash(carried, 'success');

    // A form inside the provider dialog whose answer is *not* dialog content
    // (the enable action answers with the whole grid, because the card is what
    // the operator looks at next) closes the dialog it came from. One rule, no
    // per-form markup: if the request started inside `#provider-dialog` and the
    // swap landed outside it, the dialog is done.
    //
    // `region`, not `target`: an `outerHTML` swap hands back the detached old
    // node, whose `closest()` walks a severed tree and always answers "outside"
    // — that is what closed the dialog right after a key was added to it.
    // Where the landing place cannot be proven (detached and unresolvable), the
    // dialog stays open: never close on doubt.
    var origin = event.detail.elt;
    var nativeDialog = document.getElementById('provider-dialog');
    var cameFromDialog = origin && origin.closest && nativeDialog &&
      origin.closest('#provider-dialog-body');
    var landedInDialog = nativeDialog && region.isConnected && region.closest &&
      region.closest('#provider-dialog-body');
    if (cameFromDialog && region.isConnected && !landedInDialog && nativeDialog.open) {
      nativeDialog.close();
    }

    // Content is in place first, then the dialog opens: opening before the swap
    // is what made the dialog flicker in the old UI, and `hx-trigger="load"`
    // (which opened it with a third request) is gone.
    if (landedInDialog && nativeDialog && !nativeDialog.open) {
      nativeDialog.showModal();
      return;
    }

    // Nested dialogs swapped in by htmx (HYP-429/T2: the provider dialog's
    // "Models" sub-dialog and its Add form) open themselves *after* their
    // content is in place. They are native `<dialog>` + `showModal()` for the
    // same reason the confirm is: `#provider-dialog` is in the top layer, and a
    // Bootstrap `.modal` from inside it can never be seen (HYP-420).
    //
    // `outerHTML` swaps replace the target, so re-resolve it by id first — the
    // detached node still matches `data-open-on-swap` but is no longer in the
    // document, and opening that one would leave the operator with nothing.
    var openable = [];
    var scope = region.isConnected ? region : (target.id && document.getElementById(target.id));
    if (scope) {
      if (scope.matches && scope.matches('dialog[data-open-on-swap]')) openable.push(scope);
      openable = openable.concat(
        Array.prototype.slice.call(scope.querySelectorAll('dialog[data-open-on-swap]'))
      );
    }
    openable.forEach(function (dialog) {
      if (dialog.open) return;
      if (typeof dialog.showModal === 'function') {
        dialog.showModal();               // top layer, stacked above its parent
      } else {
        dialog.setAttribute('open', '');  // very old engine: still visible
      }
    });
    if (openable.length) return;
    var modal = target.closest('.modal');
    if (!modal || modal.classList.contains('show')) return;
    window.bootstrap.Modal.getOrCreateInstance(modal).show();
  });

  // `[data-close-dialog]` — the close button of a swapped-in dialog fragment.
  // One listener for every dialog in the app, so no template needs `onclick` or
  // `hx-on:` (markup describes *what*, this file decides *how*). Native
  // `<dialog>` answers `close()`, Bootstrap modal answers `hide()`.
  document.addEventListener('click', function (event) {
    var elt = event.target.closest('[data-close-dialog]');
    if (!elt) return;
    var native = elt.closest('dialog');
    if (native) {
      native.close();
      return;
    }
    var owner = elt.closest('.modal');
    if (!owner) return;
    var instance = window.bootstrap.Modal.getInstance(owner);
    if (instance) instance.hide();
  });

  // `dialog[data-close-on-backdrop]` — the HTML spec only closes a modal
  // `<dialog>` on Escape or an explicit `close()`, so a click on the backdrop
  // does nothing unless it is wired by hand. The click's target is the dialog
  // itself only for the backdrop; a click inside the body targets a descendant
  // and is ignored.
  document.addEventListener('click', function (event) {
    if (event.target.matches && event.target.matches('dialog[data-close-on-backdrop]')) {
      event.target.close();
    }
  });

  /* ------------------------- 4. legacy screens, behaviour moved out of markup */
  // Stage 2's gate (`ui-gate.mjs`) allows **zero** `on*=` attributes in any
  // template, including the screens stages 3 and 4 have not rebuilt yet. Their
  // behaviour did not disappear — it moved here, behind one `data-*` attribute
  // each, so the markup describes *what* and this file decides *how*.

  // `data-fill="#field"` — copy the element's `data-model` into that field
  // (click a suggested upstream model to use it).
  document.addEventListener('click', function (event) {
    var elt = event.target.closest('[data-fill]');
    if (!elt) return;
    var field = document.querySelector(elt.getAttribute('data-fill'));
    if (!field) return;
    event.preventDefault();
    field.value = elt.getAttribute('data-model') || elt.getAttribute('data-fill-value') || '';
    field.focus();
  });

  // `data-navigate="/providers/new?preset="` — a <select> whose value is the
  // navigation. A `change` listener keeps the old behaviour exactly.
  document.addEventListener('change', function (event) {
    var elt = event.target;
    if (!elt.matches || !elt.matches('[data-navigate]')) return;
    window.location = elt.getAttribute('data-navigate') + encodeURIComponent(elt.value);
  });

  // `data-suggest-url="/providers/{id}/models?pick=1"` — fetch a provider's model
  // list into `data-suggest-target`, using the id currently in `data-suggest-from`.
  // `{id}` is substituted here because htmx cannot interpolate a request path.
  document.addEventListener('click', function (event) {
    var elt = event.target.closest('[data-suggest-url]');
    if (!elt) return;
    var source = document.querySelector(elt.getAttribute('data-suggest-from'));
    var target = elt.getAttribute('data-suggest-target');
    if (!source || !source.value || !target) return;
    event.preventDefault();
    var url = elt
      .getAttribute('data-suggest-url')
      .replace('{id}', encodeURIComponent(source.value));
    window.htmx.ajax('GET', url, { target: target, swap: 'innerHTML' });
  });

  // `dialog[data-close-on-backdrop]` — a click on the backdrop (the dialog box
  // itself, not its content) closes it.
  document.addEventListener('click', function (event) {
    if (event.target.matches && event.target.matches('dialog[data-close-on-backdrop]')) {
      event.target.close();
    }
  });
})();
