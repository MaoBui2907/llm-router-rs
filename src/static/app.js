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
  // `data-focus-id` of the last control the operator focused — the dialog opener.
  // htmx's `afterSwap` carries `detail.elt` as the swapped target for an
  // `outerHTML` swap into a `<dialog>`, so the hook has to be remembered here
  // instead of read off the event (measured, HYP-444).
  var focusMemory = null;
  // Which control opened each dialog, keyed by dialog id: a fragment that adds a
  // nested dialog re-renders its parent as still-open, so the re-rendered parent
  // must keep the *original* opener instead of the nested button that caused the
  // swap.
  var dialogOpeners = {};
  document.addEventListener('focusin', function (event) {
    var elt = event.target.closest && event.target.closest('[data-focus-id]');
    if (elt) focusMemory = elt.getAttribute('data-focus-id');
  }, true);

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

    // HYP-435: a quota fragment that landed in the dialog is summarised before
    // the dialog opens, so the operator never sees a provider block claiming
    // "available" above a list of failed keys. HYP-468: the same body carries the
    // progress tracks whose width this file paints (`quota.html` may not).
    if (landedInDialog) {
      var landedBody = document.getElementById('provider-dialog-body');
      paintQuotaBars(landedBody);
      summarizeQuota(landedBody);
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
      // Focus comes back to the control that opened the dialog. The browser's
      // own restore is not enough: a click on the backdrop focuses the dialog
      // itself, and the swap that brought a nested dialog in replaced its
      // opener (`outerHTML` on the Models dialog replaces its Add button), so
      // the operator ends up on `<body>`. Remember the hook and put focus back
      // on the same `data-focus-id` in the new markup (HYP-444, measured in
      // Chromium at 360px and 1440px).
      // The fragment that adds a nested dialog re-renders its parent as closed,
      // so the parent is opened again from inside itself: the remembered hook is
      // then a control of the parent, not the control that opened it. Keep the
      // first opener in that case — a control outside every dialog always wins.
      if (!dialog.open && focusMemory) {
        var openerEl = document.querySelector('[data-focus-id="' + focusMemory + '"]');
        var nested = !!(openerEl && openerEl.closest('dialog'));
        if (!dialogOpeners[dialog.id] || !nested) dialogOpeners[dialog.id] = focusMemory;
      }
      if (!dialog.dataset.focusBound) {
        dialog.dataset.focusBound = '1';
        dialog.addEventListener('close', function () {
          var hook = dialogOpeners[dialog.id];
          delete dialogOpeners[dialog.id];
          if (!hook) return;
          // Deferred: while the click that closed the dialog is still being
          // dispatched, the browser moves focus on its own afterwards and would
          // undo a synchronous restore (measured, backdrop click).
          setTimeout(function () {
            var back = document.querySelector('[data-focus-id="' + hook + '"]');
            if (usable(back)) back.focus();
          }, 0);
        });
      }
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

  // `dialog[data-close-on-backdrop]` — a click on the backdrop (the dialog box
  // itself, not its content) closes it.
  document.addEventListener('click', function (event) {
    if (event.target.matches && event.target.matches('dialog[data-close-on-backdrop]')) {
      event.target.close();
    }
  });

  /* ------------------------------------------------- 5. quota dialog (HYP-435) */
  // One button per provider card opens the page's single `#provider-dialog` with
  // the read-only quota fragment HYP-434 serves (`GET /providers/{id}/quota`).
  // Three things live here because no template may carry behaviour:
  //
  //   1. a card with no row yet has no id to ask about — it gets a sentence in
  //      the same dialog instead of a request that could only 404;
  //   2. the fragment's **provider** block only says which adapter answers and
  //      how many live keys exist; the numbers live in the **key** blocks. A
  //      dialog that left the provider block reading `available` above a list of
  //      failed keys would say "còn hàng" while nothing was readable, so the
  //      dialog-level status is derived from the key blocks and the provider
  //      block is neutralised when every key failed;
  //   3. an unsupported provider must show its reason **verbatim** — never a
  //      blank line — so the banner copies the fragment's own sentence.
  //
  // Nothing here reads a key: the fragment names a key by its label and its last
  // four characters only, and this file only reads status/message attributes.
  var QUOTA_UNCONFIGURED_TEXT =
    'Provider này chưa được cấu hình — chưa có key upstream để đọc quota. ' +
    'Bật toggle trên card để tạo kết nối rồi mở lại.';
  var QUOTA_NOTHING_READABLE =
    'Không key nào trong pool đọc được quota — xem lỗi của từng key bên dưới.';
  var QUOTA_PROVIDER_NOTE =
    'Trạng thái adapter ở trên không có nghĩa là còn quota — không key nào đọc được.';
  var QUOTA_SOME_KEYS_FAILED =
    'Một số key không đọc được quota — số liệu bên dưới chỉ là của những key đọc được.';
  var QUOTA_NO_REASON =
    'Provider này chưa hỗ trợ đọc quota qua API key.';

  function quotaStatusOf(block) {
    return (block && block.getAttribute('data-quota-status')) || '';
  }

  function quotaMessageOf(block) {
    if (!block) return '';
    var node = block.querySelector('[data-quota-message]');
    return node ? node.textContent.trim() : '';
  }

  // `available` / `unsupported` / `error`, derived from the key blocks. With no
  // key block at all the provider block is the only statement the fragment
  // makes (no live key ⇒ the provider block already says `unsupported`).
  function deriveQuotaStatus(root) {
    var keys = root.querySelectorAll('section[data-quota-scope="key"]');
    if (keys.length === 0) {
      var only = root.querySelector('section[data-quota-scope="provider"]');
      return quotaStatusOf(only) || 'unsupported';
    }
    var available = 0;
    var error = 0;
    var unsupported = 0;
    for (var i = 0; i < keys.length; i += 1) {
      var status = quotaStatusOf(keys[i]);
      if (status === 'available') available += 1;
      else if (status === 'error') error += 1;
      else unsupported += 1;
    }
    if (available > 0) return 'available';
    if (unsupported === keys.length) return 'unsupported';
    return 'error';            // nothing readable, and at least one key really failed
  }

  function quotaBanner(level, role, text) {
    var alert = document.createElement('div');
    alert.className = 'alert alert-' + level + ' mb-2';
    alert.setAttribute('role', role);
    alert.setAttribute('data-quota-dialog-summary', '');
    alert.textContent = text;
    return alert;
  }

  // The fragment root is located by an **attribute**, never by a class. The two
  // decorative classes the fragment carries today are being removed from it
  // (HYP-436), and a `null` root below returns silently — no banner, and the
  // provider block left reading `available` above a list of failed keys, which
  // is exactly the state the HYP-434 review forbids. Anchoring on the attribute
  // the fragment keeps, with a fallback to the parent of any quota section,
  // means a template cleanup can never switch the dialog-level status off.
  function quotaRoot(body) {
    var root = body.querySelector('[data-quota-provider]');
    if (root) return root;
    var section = body.querySelector('section[data-quota-scope]');
    return section ? section.parentElement : null;
  }

  // Runs on the swapped-in dialog body. Idempotent: the attribute it writes on
  // the fragment root is also the guard, so a second `afterSwap` for the same
  // content cannot stack a second banner.
  function summarizeQuota(body) {
    if (!body) return;
    var root = quotaRoot(body);
    if (!root || root.getAttribute('data-quota-dialog-status')) return;

    var provider = root.querySelector('section[data-quota-scope="provider"]');
    var keys = root.querySelectorAll('section[data-quota-scope="key"]');
    var status = deriveQuotaStatus(root);
    root.setAttribute('data-quota-dialog-status', status);

    var failed = 0;
    for (var i = 0; i < keys.length; i += 1) {
      if (quotaStatusOf(keys[i]) === 'error') failed += 1;
    }

    if (status === 'error') {
      if (provider) {
        // The provider block must stop reading as "quota readable" — it only
        // ever meant "an adapter exists and there are live keys".
        provider.setAttribute('data-quota-status', 'error');
        var note = document.createElement('p');
        note.className = 'small text-danger mb-0';
        note.setAttribute('data-quota-derived-note', '');
        note.textContent = QUOTA_PROVIDER_NOTE;
        provider.appendChild(note);
      }
      body.insertBefore(quotaBanner('danger', 'alert', QUOTA_NOTHING_READABLE), root);
      return;
    }

    if (status === 'unsupported') {
      var reason = '';
      for (var k = 0; k < keys.length && !reason; k += 1) reason = quotaMessageOf(keys[k]);
      if (!reason) reason = quotaMessageOf(provider);
      if (!reason) reason = QUOTA_NO_REASON;
      body.insertBefore(quotaBanner('secondary', 'status', reason), root);
      return;
    }

    if (failed > 0) {
      body.insertBefore(quotaBanner('warning', 'status', QUOTA_SOME_KEYS_FAILED), root);
    }
  }

  // HYP-468 — width of a quota progress track. `quota.html` may not carry
  // `style=` (AC-1: templates are markup, this file is behaviour), so the
  // fragment publishes the **clamped** percentage in `data-quota-bar` and this
  // paints it. The number the upstream reported stays visible as text next to the
  // track, so the bar is an addition and never the only evidence: a fragment read
  // without this file is still correct, just flat.
  function paintQuotaBars(body) {
    if (!body) return;
    var bars = body.querySelectorAll('[data-quota-bar]');
    for (var i = 0; i < bars.length; i += 1) {
      var percent = parseInt(bars[i].getAttribute('data-quota-bar'), 10);
      if (isNaN(percent)) continue;
      bars[i].style.width = Math.max(0, Math.min(100, percent)) + '%';
    }
  }

  // `[data-open-quota][data-quota-unconfigured]` — a card with no provider row.
  // Same dialog, same mount point, no request.
  document.addEventListener('click', function (event) {
    var elt = event.target.closest && event.target.closest('[data-quota-unconfigured]');
    if (!elt) return;
    event.preventDefault();
    var body = document.getElementById('provider-dialog-body');
    var dialog = document.getElementById('provider-dialog');
    if (!body || !dialog) return;

    body.textContent = '';
    var root = document.createElement('div');
    // Same anchor as the swapped-in fragment: an attribute, not a class.
    root.setAttribute('data-quota-provider', elt.getAttribute('data-open-quota') || '');
    root.setAttribute('data-quota-dialog-status', 'unconfigured');

    var head = document.createElement('div');
    head.className = 'd-flex align-items-center gap-2 border-bottom pb-2 mb-3';
    var title = document.createElement('h2');
    title.className = 'h5 mb-0';
    title.textContent = 'Quota · ' + (elt.getAttribute('data-open-quota') || '');
    var close = document.createElement('button');
    close.type = 'button';
    close.className = 'btn-close ms-auto';
    close.setAttribute('data-close-dialog', '');
    close.setAttribute('aria-label', 'Đóng');
    head.append(title, close);

    var message = document.createElement('p');
    message.className = 'mb-0';
    message.setAttribute('data-quota-message', '');
    message.textContent = QUOTA_UNCONFIGURED_TEXT;

    root.append(head, message);
    body.appendChild(root);
    if (!dialog.open) {
      if (typeof dialog.showModal === 'function') dialog.showModal();
      else dialog.setAttribute('open', '');
    }
  });

  /* --------------------------------- 6. alias form filters (HYP-447) */
  // Two selects of the alias form depend on each other: the plane decides which
  // providers can serve the alias, and the provider decides which activated
  // models the model dropdown offers. Both rules used to be inline `<script>` in
  // `models/form.html`; they live here now because the same form also renders
  // inside the `#alias-dialog` fragment, and a fragment's copy would drift from
  // the page's.
  //
  // Wired on load and after every swap. Each form carries the attribute it was
  // bound under, so a second pass cannot stack a second listener (two would fire
  // the filter twice and, on a plane change, fight over the selection).
  function planeValue(form) {
    var select = form.querySelector('select[name="plane"]');
    if (select) return select.value;
    var checked = form.querySelector('input[name="plane"]:checked');
    return checked ? checked.value : '';
  }

  // A plane change repoints which providers are usable. The browser never
  // submits in between, so the filtering happens from `data-capability`.
  function applyPlane(form, plane) {
    var selects = form.querySelectorAll('select[name="provider_id"]');
    for (var i = 0; i < selects.length; i += 1) {
      var select = selects[i];
      var j;
      for (j = 0; j < select.options.length; j += 1) {
        var option = select.options[j];
        var capability = option.getAttribute('data-capability') || '';
        var serves = capability === plane || capability === 'llm+decision';
        option.disabled = !serves;
        option.textContent = (option.getAttribute('data-label') || '') +
          (serves ? '' : ' (khác mặt phẳng)');
      }
      if (select.selectedIndex < 0 || select.options[select.selectedIndex].disabled) {
        for (j = 0; j < select.options.length; j += 1) {
          if (!select.options[j].disabled) {
            select.selectedIndex = j;
            break;
          }
        }
      }
      // The model dropdown of the same form is filtered by this provider, so the
      // select has to announce its new value: assigning it fires no event.
      select.dispatchEvent(new Event('change'));
    }
  }

  // The model dropdown only offers the active models of the provider selected in
  // **that** form. A selection that no longer belongs to it is cleared rather
  // than guessed: the server refuses a model that is not active, so an empty
  // field is the honest state.
  function syncModels(form) {
    var provider = form.querySelector('select[name="provider_id"]');
    var model = form.querySelector('select[data-model-select]');
    if (!provider || !model) return;
    var owner = provider.value;
    var selected = model.value;
    var kept = selected === '';
    for (var i = 0; i < model.options.length; i += 1) {
      var option = model.options[i];
      var providerId = option.getAttribute('data-provider');
      var usable = !providerId || providerId === owner;
      option.disabled = !usable;
      option.hidden = !usable;
      if (usable && !kept && option.value === selected) kept = true;
    }
    if (!kept) model.value = '';
  }

  function initFormFilters(root) {
    var forms = root.querySelectorAll('form');
    for (var i = 0; i < forms.length; i += 1) {
      var form = forms[i];
      if (form.dataset.modelFilterBound !== '1' && form.querySelector('select[data-model-select]')) {
        form.dataset.modelFilterBound = '1';
        (function (owner) {
          var provider = owner.querySelector('select[name="provider_id"]');
          if (provider) provider.addEventListener('change', function () { syncModels(owner); });
          syncModels(owner);
        })(form);
      }
      if (form.dataset.planeFilterBound !== '1' && form.hasAttribute('data-plane-form')) {
        form.dataset.planeFilterBound = '1';
        (function (owner) {
          var controls = owner.querySelectorAll('[name="plane"]');
          for (var j = 0; j < controls.length; j += 1) {
            controls[j].addEventListener('change', function () { applyPlane(owner, planeValue(owner)); });
          }
        })(form);
      }
    }
  }

  initFormFilters(document);
  document.body.addEventListener('htmx:afterSwap', function () {
    // The new markup is bound on its own nodes; the guards above keep the rest
    // untouched, so this is safe to run for every swap on the page.
    initFormFilters(document);
  });

  /* --------------------------------- 7. usage live poll (HYP-495) */
  // The /usage table refreshes itself every ~5s: the page renders one polling
  // element (`[data-usage-live]` — the anchor row above the table, or the empty
  // block), which carries `hx-trigger="lr-usage-refresh"`. This file owns the
  // timer instead of `hx-trigger="every 5s"` for the three lifecycle rules a
  // CSS-free htmx attribute cannot express:
  //
  //   * a hidden tab makes no requests;
  //   * an open native dialog (a row's detail, a confirm) pauses the poll, so a
  //     row swap can never repaint the table behind the dialog the operator is
  //     reading (the dialog element itself is outside the swap target, but the
  //     table underneath must stay put for the fields to keep matching it);
  //   * a poll already in flight is not stacked — htmx marks the requesting
  //     element with `htmx-request`, and `hx-sync="this:drop"` is the same rule
  //     in the served markup. If the anchor is ever absent (other admin pages,
  //     or a page mid-navigation), the tick simply does nothing.
  //
  // The anchor is re-resolved on every tick because the swap replaces it: the
  // answer carries a fresh anchor with the advanced `after=` cursor.
  var USAGE_REFRESH_MS = 5000;
  var usageTimer = null;

  function usageLiveElement() {
    return document.querySelector('[data-usage-live]');
  }

  function usageRefreshAllowed() {
    if (document.hidden || document.visibilityState === 'hidden') return false;
    if (document.querySelector('dialog[open]')) return false;
    return true;
  }

  function usageTick() {
    var anchor = usageLiveElement();
    if (!anchor) return;
    if (!usageRefreshAllowed()) return;
    if (anchor.classList.contains('htmx-request')) return;
    anchor.dispatchEvent(new CustomEvent('lr-usage-refresh', { bubbles: true }));
  }

  function stopUsagePoll() {
    if (usageTimer !== null) {
      window.clearInterval(usageTimer);
      usageTimer = null;
    }
  }

  if (usageLiveElement()) {
    usageTimer = window.setInterval(usageTick, USAGE_REFRESH_MS);
    // Leaving the page (navigation, back/forward, tab discard) clears the
    // interval so nothing keeps firing against a document that is gone.
    window.addEventListener('pagehide', stopUsagePoll);
  }
})();
