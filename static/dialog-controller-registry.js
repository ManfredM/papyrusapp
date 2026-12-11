(function initPapyrusDialogControllers(root) {
  "use strict";
  const controllers = new Map();
  function register(id, mount) {
    if (!id || typeof mount !== "function") throw new TypeError("Dialog controller registration requires id and mount function");
    if (controllers.has(id)) throw new TypeError(`Duplicate Dialog controller: ${id}`);
    controllers.set(id, mount);
    return mount;
  }
  // Issue #464 / DET-PAP-203: a composition's `copy.<key>` that its caller
  // does not provide comes from the catalogue entry `dialogs.<id>.<key>` in the
  // interface language, never from the composition's English fallback. The
  // caller's own copy always wins.
  let copyResolver = null;
  function setCopyResolver(resolver) { copyResolver = typeof resolver === "function" ? resolver : null; }
  function withCatalogueCopy(id, options) {
    if (!copyResolver || !options || !options.model) return options;
    const catalogue = copyResolver(id) || {};
    if (!Object.keys(catalogue).length) return options;
    return { ...options, model: { ...options.model, copy: { ...catalogue, ...(options.model.copy || {}) } } };
  }
  function mount(id, options) {
    if (id && typeof id === "object") { options = id; id = options.id; }
    options = withCatalogueCopy(id, options || {});
    const controller = controllers.get(id);
    if (controller) return controller(options || {});
    // DET-PAP-203 (issue #463): a controller module exists only for local
    // behavior; every other composition mounts as render-plus-bind here. A
    // typo'd id still fails loudly below.
    if (!root.PapyrusSignalDialogs?.has?.(id)) throw new TypeError(`Missing Dialog controller: ${id}`);
    return bind(root.PapyrusSignalDialogs.render(id, options || {}), options || {});
  }
  function actionContext(dialog, options, control, event) {
    const owner = control.closest?.("details[data-provider-key], [data-dialog-record], [data-recipient-record], [data-person-record], [data-credential-card]")
      || control.closest?.("[data-provider-key], [data-recipient-identity], [data-person-identity], [data-identity-fingerprint], [data-credential-id]");
    const dataset = { ...(owner?.dataset || {}), ...(control.dataset || {}) };
    return {
      action: control.dataset.dialogAction,
      event,
      dialog,
      model: options.model || {},
      control,
      owner: owner || control,
      dataset,
      value: ["INPUT", "TEXTAREA", "SELECT"].includes(control.tagName) ? control.value : owner?.querySelector?.("input, textarea, select")?.value,
      files: control.files || null,
      checked: "checked" in control ? Boolean(control.checked) : undefined,
    };
  }
  function enabledActionNames(dialog) {
    return Array.from(dialog.querySelectorAll("[data-dialog-action]"))
      .filter((control) => !control.classList?.contains("editable-label") && !control.disabled && control.getAttribute?.("aria-disabled") !== "true")
      .map((control) => control.dataset.dialogAction)
      .filter(Boolean);
  }
  function validateActions(dialog, options) {
    if (options.mode !== "application") return;
    const actions = options.actions || {};
    const missing = Array.from(new Set(enabledActionNames(dialog).filter((name) => typeof actions[name] !== "function")));
    if (missing.length && options.deferActions === true) {
      for (const control of dialog.querySelectorAll("[data-dialog-action]")) {
        if (!missing.includes(control.dataset.dialogAction) || control.disabled) continue;
        control.disabled = true;
        control.dataset.dialogDeferredDisabled = "true";
      }
      return;
    }
    if (missing.length) throw new TypeError(`Application Dialog ${dialog.id || "(unnamed)"} is missing callbacks: ${missing.join(", ")}`);
  }
  function bind(mounted, options) {
    validateActions(mounted, options);
    mounted.__papyrusDialogActions = { ...(options.actions || {}) };
    mounted.__papyrusDialogModel = options.model || {};
    mounted.__papyrusDialogDismiss = typeof options.dismiss === "function" ? options.dismiss : null;
    for (const control of mounted.querySelectorAll("[data-dialog-action]")) {
      if (control.classList?.contains("editable-label")) continue;
      if (control.dataset?.dialogEvent === "model-picker") continue;
      // Issue #1092: a field whose value is only meaningful once complete
      // (a number with a range) commits on change instead of every keystroke.
      const type = control.matches?.("input[type=checkbox], input[type=file], select") || control.dataset?.dialogEvent === "change" ? "change"
        : control.matches?.("input, textarea") ? "input" : "click";
      control.addEventListener(type, function dispatchDialogAction(event) {
        // REQ-PAP-229 / DET-PAP-203: a nested semantic control owns its
        // activation. Editable labels are gesture-bound rather than click
        // actions, so an ordinary name click still reaches its selectable row.
        const nearestAction = event.target?.closest?.("[data-dialog-action]");
        if (nearestAction && nearestAction !== control && !nearestAction.classList?.contains("editable-label")) return undefined;
        const dialog = control.closest?.("dialog") || mounted;
        const handler = dialog.__papyrusDialogActions?.[control.dataset.dialogAction];
        if (typeof handler !== "function") throw new TypeError(`Missing Dialog callback: ${control.dataset.dialogAction}`);
        try {
          // REQ-PAP-353 / UT-PAP-440: WebKit pointer/label activation does not
          // focus checkboxes. Establish the activated switch before a save can
          // replace it; transition still restores the latest focus at settlement.
          if (type === "change" && control.matches?.("input[type=checkbox]")
              && !control.disabled && control.ownerDocument?.activeElement !== control) {
            control.focus?.({ preventScroll: true });
          }
          const result = handler(actionContext(dialog, options, control, event));
          if (result && typeof result.then === "function") {
            return result.catch((error) => reportFailure(dialog, options, error));
          }
          return result;
        } catch (error) {
          return reportFailure(dialog, options, error);
        }
      });
    }
    function cancelOrClose(owner, event) {
      const dismiss = owner.__papyrusDialogDismiss;
      if (typeof dismiss === "function") {
        try {
          const result = dismiss({ event, dialog: owner, model: owner.__papyrusDialogModel || {} });
          if (result && typeof result.then === "function") return result.catch((error) => reportFailure(owner, options, error));
          return result;
        } catch (error) {
          return reportFailure(owner, options, error);
        }
      }
      const cancel = owner.__papyrusDialogActions?.cancel;
      if (typeof cancel === "function") {
        try {
          const result = cancel({ event, dialog: owner, model: owner.__papyrusDialogModel || {} });
          if (result && typeof result.then === "function") return result.catch((error) => reportFailure(owner, options, error));
          return result;
        } catch (error) {
          return reportFailure(owner, options, error);
        }
      }
      owner.close?.();
      return undefined;
    }
    mounted.querySelector?.(".dialog-close")?.addEventListener("click", function closeDialogFromTitlebar(event) {
      return cancelOrClose(this.closest?.("dialog") || mounted, event);
    });
    mounted.addEventListener?.("keydown", function cancelDialogFromKeyboard(event) {
      if (event.key !== "Escape" || event.defaultPrevented) return undefined;
      event.preventDefault?.();
      event.stopPropagation?.();
      return cancelOrClose(event.currentTarget || mounted, event);
    });
    mounted.onclose = function dispatchDialogClose(event) {
      const owner = event?.currentTarget || this || mounted;
      const handler = owner.__papyrusDialogActions?.close;
      if (typeof handler === "function") return handler({ event, dialog: owner, model: owner.__papyrusDialogModel || {} });
      return undefined;
    };
    mounted.oncancel = function dispatchDialogCancel(event) {
      event.preventDefault?.();
      const owner = event?.currentTarget || this || mounted;
      return cancelOrClose(owner, event);
    };
    return mounted;
  }
  function configure(dialog, actions) {
    if (!dialog) throw new TypeError("Dialog controller configuration requires a mounted Dialog");
    dialog.__papyrusDialogActions = { ...(actions || {}) };
    for (const control of dialog.querySelectorAll('[data-dialog-deferred-disabled="true"]')) {
      if (typeof dialog.__papyrusDialogActions[control.dataset.dialogAction] !== "function") continue;
      control.disabled = false;
      delete control.dataset.dialogDeferredDisabled;
    }
    return dialog;
  }
  function replace(current, next) {
    if (!current || !next || current === next) return next || current;
    if (!current.open) {
      current.replaceWith(next);
      return next;
    }
    const keep = new Set(["id", "open"]);
    for (const attribute of Array.from(current.attributes || [])) {
      if (!keep.has(attribute.name)) current.removeAttribute(attribute.name);
    }
    for (const attribute of Array.from(next.attributes || [])) {
      if (attribute.name !== "id" && attribute.name !== "open") current.setAttribute(attribute.name, attribute.value);
    }
    current.className = next.className;
    current.replaceChildren(...Array.from(next.children));
    current.__papyrusDialogActions = next.__papyrusDialogActions;
    current.__papyrusDialogModel = next.__papyrusDialogModel;
    current.__papyrusDialogDismiss = next.__papyrusDialogDismiss;
    current.onclose = next.onclose;
    current.oncancel = next.oncancel;
    return current;
  }
  function reportFailure(current, options, error) {
    const failure = error instanceof Error ? error : new Error(String(error));
    const reporter = typeof options?.reportError === "function" ? options.reportError : root.console?.error?.bind(root.console);
    reporter?.(failure);
    const titlebar = current?.querySelector?.(":scope > .dialog-titlebar") || current?.querySelector?.(".dialog-titlebar");
    const Signal = options?.Signal || root.PapyrusSignal;
    if (titlebar && Signal?.dialogTitlebar?.configure) {
      const configuredMessage = typeof options?.errorMessage === "function"
        ? options.errorMessage(failure)
        : options?.errorMessage;
      Signal.dialogTitlebar.configure(titlebar, {
        feedback: {
          kind: "error",
          text: typeof configuredMessage === "string" && configuredMessage.trim()
            ? configuredMessage
            : "Papyrus could not update this screen. Try again.",
        },
      });
    }
    return current;
  }
  function transition(current, options) {
    if (!current) throw new TypeError("Dialog transition requires a current Dialog");
    try {
      const wasOpen = Boolean(options?.open || current.open);
      const active = current.ownerDocument?.activeElement;
      const focusedInside = active && current.contains?.(active) ? active : null;
      const focusedId = focusedInside?.id || "";
      const focusedAction = focusedInside?.closest?.("[data-dialog-action]")?.dataset?.dialogAction;
      const next = mount(options || {});
      const committed = replace(current, next);
      if (wasOpen && !committed.open) committed.showModal?.();
      const anchor = (focusedId && committed.querySelector?.(`[id="${focusedId}"]`))
        || (focusedAction && committed.querySelector?.(`[data-dialog-action="${focusedAction}"]`));
      if (anchor) anchor.focus?.();
      return committed;
    } catch (error) {
      return reportFailure(current, options || {}, error);
    }
  }
  function ids() { return Array.from(controllers.keys()).sort(); }
  function has(id) { return controllers.has(id); }
  root.PapyrusDialogControllers = Object.freeze({ register, mount, bind, configure, replace, transition, reportFailure, actionContext, validateActions, has, ids, setCopyResolver });
})(typeof window !== "undefined" ? window : globalThis);
