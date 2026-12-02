// First-open chrome guide (DET-PAP-220, REQ-PAP-235). Feature owns the
// step list; Signal owns Spotlight anatomy.
(function (root) {
  // Issue #1191 (REQ-PAP-235): document steps first, then the rail, so the
  // tour never points at a control that is not on screen.
  const STEPS = Object.freeze([
    {
      id: "document",
      titleKey: "firstOpen.step1.title",
      supportingKey: "firstOpen.step1.supporting",
      primaryKey: "firstOpen.next",
      primary: "next",
      anchor: "viewport",
    },
    {
      id: "sources",
      titleKey: "firstOpen.step2.title",
      supportingKey: "firstOpen.step2.supporting",
      primaryKey: "firstOpen.addSource",
      primary: "sources",
      anchor: "chat-source-manage",
    },
    {
      id: "listen",
      titleKey: "firstOpen.listen.title",
      supportingKey: "firstOpen.listen.supporting",
      primaryKey: "firstOpen.next",
      primary: "next",
      anchor: "chat-ambient",
    },
    {
      id: "model",
      titleKey: "firstOpen.step4.title",
      supportingKey: "firstOpen.step4.supporting",
      // REQ-PAP-255: stage 1 of Windows offers company models only.
      primaryKey: "firstOpen.next",
      primary: "next",
      anchor: "composer-model-provider",
    },
    {
      id: "sharing",
      titleKey: "firstOpen.step7.title",
      supportingKey: "firstOpen.share.supporting",
      primaryKey: "firstOpen.showSharing",
      primary: "sharing",
      anchor: "share-button",
    },
    {
      id: "download",
      titleKey: "firstOpen.step6.title",
      supportingKey: "firstOpen.step6.supporting",
      primaryKey: "firstOpen.next",
      primary: "next",
      anchor: "download-btn",
    },
    {
      id: "style",
      titleKey: "firstOpen.style.title",
      supportingKey: "firstOpen.style.supporting",
      primaryKey: "firstOpen.next",
      primary: "next",
      anchor: "designs-button",
    },
    {
      id: "library",
      titleKey: "firstOpen.library.title",
      supportingKey: "firstOpen.library.supporting",
      primaryKey: "firstOpen.next",
      primary: "next",
      anchor: "library-toggle",
    },
    {
      id: "communications",
      titleKey: "firstOpen.communications.title",
      supportingKey: "firstOpen.communications.supporting",
      primaryKey: "firstOpen.next",
      primary: "next",
      anchor: "peers-button",
    },
    {
      id: "keys",
      titleKey: "firstOpen.settings.title",
      supportingKey: "firstOpen.settings.supporting",
      primaryKey: "firstOpen.addKey",
      primary: "keys",
      anchor: "settings-button",
    },
    {
      id: "people",
      titleKey: "firstOpen.step8.title",
      supportingKey: "firstOpen.step8.supporting",
      primaryKey: "firstOpen.startWorking",
      primary: "start",
      anchor: "people-button",
    },
  ]);

  function steps() {
    return STEPS.slice();
  }

  // On screen: laid out, and not hidden by visibility (the folded rail drawer
  // keeps its box but is hidden).
  function rendered(node) {
    if (!node || typeof node.getClientRects !== "function" || !node.getClientRects().length) return false;
    return typeof node.checkVisibility !== "function" || node.checkVisibility({ visibilityProperty: true });
  }

  // The named control when it is on screen; a folded rail entry points at the
  // Workspaces button, a document action under More at More; otherwise none.
  function resolveAnchor(document, id) {
    if (id === "viewport") {
      return document.querySelector(".document-viewport") || document.querySelector("#canvas");
    }
    const node = document.getElementById(id);
    if (!node) return null;
    const wrap = node.closest && node.closest(".cselect");
    if (wrap) return wrap.querySelector(".cselect-trigger") || wrap;
    if (rendered(node)) return node;
    const fallback = node.closest && node.closest("#workspace-rail") ? document.getElementById("rail-menu")
      : node.closest && node.closest(".headerbar__actions") ? document.getElementById("document-more") : null;
    return rendered(fallback) ? fallback : null;
  }


  function shouldDock(document) {
    const width = document.defaultView && document.defaultView.innerWidth;
    return typeof width === "number" && width <= 360;
  }

  function createController(options) {
    const Signal = options.Signal;
    const t = options.t || ((key) => key);
    const api = options.api;
    const document = options.document;
    if (!Signal || typeof Signal.spotlight !== "function") {
      throw new TypeError("PapyrusFirstOpenGuide requires PapyrusSignal.spotlight");
    }
    // Issue #1227: the listening step only where ambient listening is admitted.
    const active = STEPS.filter((step) => step.id !== "listen" || options.listening === true);
    let index = 0;
    let root = null;
    let completed = false;
    const opened = { sources: false, keys: false, sharing: false };
    let generation = 0;

    function caption() {
      return t("firstOpen.progress", { current: index + 1, total: active.length });
    }

    function hide() {
      if (root) root.hidden = true;
    }

    function show() {
      if (root) root.hidden = false;
    }

    async function complete() {
      generation += 1;
      if (completed) return;
      completed = true;
      hide();
      if (root && root.parentNode) {
        if (typeof root.remove === "function") root.remove();
        else root.parentNode.removeChild(root);
      }
      root = null;
      if (api) await api("/first-open-guide/complete", { method: "POST" });
    }

    function paint() {
      const step = active[index];
      if (!step) return complete();
      const docked = shouldDock(document);
      const primary = Signal.button({
        text: t(step.primaryKey),
        variant: "primary",
        onClick: () => { void advance(); },
      });
      primary.setAttribute("data-first-open-action", step.primary);
      const actions = [primary];
      const dismiss = Signal.iconButton({
        variant: "quiet",
        symbol: "close",
        label: t("firstOpen.dismiss"),
        onClick: () => { void complete(); },
      });
      dismiss.setAttribute("data-first-open-action", "dismiss");
      if (root && root.parentNode) {
        if (typeof root.remove === "function") root.remove();
        else root.parentNode.removeChild(root);
      }
      const anchor = resolveAnchor(document, step.anchor);
      root = Signal.spotlight({
        document,
        title: t(step.titleKey),
        supporting: t(step.supportingKey),
        caption: caption(),
        docked,
        anchor,
        control: dismiss,
        actions,
        attributes: { "data-first-open-step": step.id },
      });
      const host = options.host || document.body;
      if (host) host.appendChild(root);
      layout();
    }

    // Place the card against what is on screen now. Startup reveals the rail
    // after the first step is painted, and a resize can fold it into its
    // drawer, so placement is redone then too (issue #1191).
    function layout() {
      const step = active[index];
      if (!root || !step || typeof Signal.spotlight.layout !== "function") return;
      const anchor = resolveAnchor(document, step.anchor);
      // The tour keeps clear of the workspace rail while the rail is on screen.
      const rail = document.getElementById && document.getElementById("workspace-rail");
      const railBox = rendered(rail) && rail.getBoundingClientRect();
      const beside = Boolean(anchor && anchor.closest && anchor.closest("#workspace-rail"));
      Signal.spotlight.layout(root, {
        anchor,
        docked: shouldDock(document),
        // A rail entry is pointed at from beside it, not from below.
        side: beside ? "end" : "below",
        header: document.querySelector && document.querySelector(".headerbar"),
        startEdge: railBox && railBox.left <= 0 && railBox.right > 0 ? railBox.right : 0,
        // ...and above the status footer, except beside the rail's lowest
        // entries, which sit level with the footer.
        endEdge: beside ? 0 : footerTop(),
      });
    }

    function footerTop() {
      const status = document.getElementById && document.getElementById("status");
      const footer = status && status.closest && status.closest("footer");
      return rendered(footer) ? footer.getBoundingClientRect().top : 0;
    }

    function relayout() {
      if (!completed) layout();
    }
    const view = document.defaultView;
    if (view && typeof view.addEventListener === "function") view.addEventListener("resize", relayout);
    // Until startup is ready the page is hidden and the rail has no visible
    // box; place the card again once it is shown.
    if (view && typeof view.MutationObserver === "function" && document.documentElement) {
      new view.MutationObserver(relayout).observe(document.documentElement, { attributes: true, attributeFilter: ["data-papyrus-startup"] });
    }

    async function advance() {
      const step = active[index];
      if (!step) return complete();
      if (step.primary === "start") return complete();
      if (step.primary === "sources") {
        opened.sources = true;
        if (options.openSources) options.openSources();
      } else if (step.primary === "keys") {
        opened.keys = true;
        if (options.openKeys) options.openKeys();
      } else if (step.primary === "sharing") {
        opened.sharing = true;
        if (options.openSharing) options.openSharing();
      }
      index += 1;
      if (index >= active.length) return complete();
      paint();
      // Settings is a workspace: the next step waits until it is left (resume()).
      if (step.primary === "keys") hide();
    }

    function resume() {
      if (completed || !root) return;
      show();
    }

    function start() {
      if (options.pending === false || completed) return Promise.resolve(null);
      return replay();
    }

    // Step 1 is painted once the application has prepared the page (REQ-PAP-235):
    // left Settings and, with nothing open, opened the guide document.
    async function replay() {
      if (options.isHeaderLocked && options.isHeaderLocked()) return null;
      const ticket = ++generation;
      completed = false;
      if (options.prepare) await options.prepare();
      if (ticket !== generation) return null;
      index = 0;
      opened.sources = false;
      opened.keys = false;
      opened.sharing = false;
      paint();
      return root;
    }

    return {
      start,
      replay,
      skip: complete,
      advance,
      resume,
      complete,
      current: () => active[index] || null,
      index: () => index,
      completed: () => completed,
      opened: () => ({ ...opened }),
      relayout,
      root: () => root,
    };
  }

  root.PapyrusFirstOpenGuide = { steps, createController, resolveAnchor };
}(typeof window === "undefined" ? globalThis : window));
