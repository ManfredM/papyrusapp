// GENERATED from design-system/dialogs/agent-plugins-dialog.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
(function registerAgentPlugins(root) {
  "use strict";
  root.PapyrusSignalDialogs.register("agent-plugins-dialog", function renderPlugins(options) {
    const ui = root.PapyrusSignalDialogKit.create(options); const model = options.model || {}; const copy = model.copy || {}; const state = options.state || model.state || "Library";
    const action = (name, label, variant, disabled, data) => ui.action(name, label, variant, disabled, Object.fromEntries(Object.entries(data || {}).map(([key, value]) => [`data-${key.replace(/[A-Z]/g, (letter) => `-${letter.toLowerCase()}`)}`, value])));
    const status = (item) => item?.status ? ui.badge(item.status, item.variant || "outline") : null;
    const record = (item, selected) => ({
      id: item.id,
      title: item.title,
      detail: item.detail,
      status: item.status ? { text: item.status, variant: item.variant || "outline" } : null,
      control: item.control,
      content: item.content,
      trailing: item.actions || item.trailing,
      selected: Boolean(selected || item.selected),
      interactive: Boolean(item.action),
      attributes: item.action ? {
        "data-dialog-action": item.action.name,
        ...Object.fromEntries(Object.entries(item.action.data || {}).map(([key, value]) => [`data-${key.replace(/[A-Z]/g, (letter) => `-${letter.toLowerCase()}`)}`, value])),
        ...(selected || item.selected ? { "aria-current": "true" } : {}),
      } : null,
    });
    const list = (items, empty, listOptions) => ui.records((items || []).map((item) => record(item)), empty, listOptions);
    const embedded = (items, empty) => list(items, empty, { embedded: true });
    // Issue #1140: a passive guidance or summary statement is a frameless notice, not a boxed one-row List.
    // Inside the edge-to-edge detail pane it takes the inset flow so it aligns with List content.
    const notice = ({ status, variant, ...item }) => ui.Signal.dialogBody({ document: ui.document, inset: true, content: [ui.notice({ ...item, status: status ? { text: status, variant: variant || "outline" } : null })] });
    const flowFacts = (rows) => ui.facts(rows || [], { density: "compact" });
    const detailBody = (content) => ui.Signal.dialogBody({ document: ui.document, content: (Array.isArray(content) ? content : [content]).filter(Boolean) });
    const compactFacts = (rows) => ui.facts(rows || [], { density: "compact", inset: true });
    const credentialRecord = (credential, allowRemove) => ui.credentialRecord({
      id: credential.id,
      title: credential.label,
      credentialLabel: copy.credentialName || "Credential name",
      credentialName: credential.deliveryName,
      detail: credential.description || copy.secretNeverShown || "Saved values are never shown.",
      status: { text: credential.status, variant: credential.variant || "outline" },
      field: credential.editing ? ui.field(copy.secretValue || "Credential value", "", copy.secretNeverShown || "The value remains readable while you enter it and is cleared after saving.", { type: "text", autocomplete: "off", attributes: { "data-credential-input": credential.id } }) : null,
      actions: credential.editing
        ? [action("credential-cancel", copy.discardChange || "Discard change", null, false, { credentialId: credential.id }), action("credential-save", copy.saveCredential || "Save credential", "primary", false, { credentialId: credential.id })]
        : credential.canEdit === false ? [] : [action("credential-edit", credential.configured ? (copy.changeCredential || "Change credential") : (copy.addCredential || "Add credential"), "primary", false, { credentialId: credential.id }), allowRemove && credential.configured && credential.canRemove !== false ? action("credential-remove", copy.removeCredential || "Remove credential", "danger-secondary", false, { credentialId: credential.id }) : null].filter(Boolean),
      attributes: { "data-credential-card": credential.id },
    });
    const serverOperations = (server) => {
      if (!server) return [];
      const credentials = server.credentials || [];
      const missingRequired = Boolean(server.missingRequired || credentials.some((credential) => credential.configured === false && credential.variant === "caution"));
      const credentialEditing = credentials.some((credential) => credential.editing);
      const connectionDetail = missingRequired
        ? (copy.connectionBlocked || "Save the required credential before testing this connection.")
        : credentialEditing
          ? (copy.connectionEditing || "Save or discard the credential change before testing this connection.")
          : (server.stateSupporting || copy.connectionReady || "Test whether the server can start and advertise tools.");
      const toolsEmpty = missingRequired
        ? { title: copy.toolsBlocked || "Connection required", supporting: copy.toolsBlockedSupporting || "Save the required credential, then test the connection to discover tools." }
        : { title: copy.noTools || "No tools advertised", supporting: copy.noToolsSupporting || "Tools appear after a successful connection." };
      const connectionActions = [
        server.canSignIn ? action("sign-in", copy.signIn || "Sign in", "primary", Boolean(server.signingIn), { serverId: server.id || "" }) : null,
        server.signedIn || server.signingIn ? action("disconnect", copy.disconnect || "Disconnect", "secondary", false, { serverId: server.id || "" }) : null,
        action("test", copy.testConnection || "Test connection", "secondary", Boolean(server.testDisabled || missingRequired || credentialEditing), { serverId: server.id || server.name || "" }),
        !missingRequired ? action("toggle-server-enabled", server.enabled ? (copy.stopServer || "Stop server") : (copy.startServer || "Start server"), server.enabled ? "secondary" : "primary", credentialEditing, { serverId: server.id || server.name || "", enabled: server.enabled ? "false" : "true" }) : null,
      ].filter(Boolean);
      const shieldExclusionToggle = ui.Signal.switchControl({
        document: ui.document,
        label: server.excludeFromPrivacyShield
          ? (copy.privacyShieldExcluded || "Excluded")
          : (copy.privacyShieldProtected || "Protected"),
        checked: Boolean(server.excludeFromPrivacyShield),
        disabled: credentialEditing,
        attributes: {
          "data-dialog-action": "toggle-server-shield-exclusion",
          "data-server-id": server.id || server.name || "",
        },
      });
      const skillGatedToggle = ui.Signal.switchControl({
        document: ui.document,
        label: server.skillGated
          ? (copy.skillGatedOn || "Skill only")
          : (copy.skillGatedOff || "Always available"),
        checked: Boolean(server.skillGated),
        disabled: credentialEditing,
        attributes: {
          "data-dialog-action": "toggle-server-skill-gated",
          "data-server-id": server.id || server.name || "",
        },
      });
      return [
        compactFacts(server.facts || []),
        credentials.length ? ui.recordSection(copy.secureValues || "Secure values", credentials.map((credential) => credentialRecord(credential, true)), null, { appearance: "flush", count: credentials.length }) : null,
        embedded([{ id: "connection-test", title: copy.connectionTest || "Connection test", detail: connectionDetail, content: [
          server.feedback ? ui.Signal.snackbar({ document: ui.document, text: server.feedback.message, kind: server.feedback.kind }) : null,
          ui.Signal.actionGroup({ document: ui.document, actions: connectionActions }),
        ].filter(Boolean) }]),
        embedded([
          {
            id: "privacy-shield-exclusion",
            title: copy.privacyShieldExclude || "Exclude from Privacy Shield",
            detail: copy.privacyShieldExcludeDetail || "Allow real personal details to be sent to this server when Privacy Shield is on. Use only for trusted systems such as an EHR. Results are still checked before they reach the cloud model.",
            control: shieldExclusionToggle,
          },
          {
            id: "skill-gated",
            title: copy.skillGated || "Only via plugin Skill",
            detail: copy.skillGatedDetail || "Make this server's tools available only on turns where you explicitly invoke a /skill from this plugin. Turn off to allow use on any turn.",
            control: skillGatedToggle,
          },
        ]),
        ui.recordSection(copy.discoveredTools || "Discovered tools", (server.tools || []).map((item) => record(item)), toolsEmpty, { appearance: "flush", count: (server.tools || []).length }),
      ].filter(Boolean);
    };
    const pluginNavigation = () => model.pluginItems || model.items || [];
    const splitShell = (navigationLabel, navigationItems, detailLabel, detailTrailing, detailContent, toolbar, detailActions) => ui.split({
      navigationLabel,
      navigationContent: embedded(navigationItems, { title: copy.empty || "No plugins installed", supporting: copy.emptyBody || "Choose an Agent Plugin folder to review." }),
      detailLabel,
      detailTrailing,
      detailContent: detailBody(detailContent),
      toolbar,
      detailActions,
    });
    let content = []; let actions = [];
    if (state === "Library") {
      const items = model.items || []; const attention = model.attentionItems || [];
      content = splitShell(
        copy.installed || "Installed plugins",
        items,
        copy.libraryDetail || "Plugin library",
        ui.badge(String(items.length)),
        [
          notice({ id: "library-guidance", title: copy.safetyTitle || "Installed code stays off until you enable it.", detail: copy.safetyBody || "Plugins can add assistant Skills and local MCP servers. Review every package and native-code risk first." }),
          compactFacts([[copy.installed || "Installed", String(items.length)], [copy.attention || "Needs attention", String(attention.length)]]),
        ],
        ui.Signal.actionGroup({ document: ui.document, actions: [action("install", copy.install || "Install a plugin", "primary")] }),
      );
    } else if (state === "Plugin" || (["Server", "Server credential entry", "Remote server"].includes(state) && model.combinedPlugin)) {
      const toggle = ui.Signal.switchControl({ document: ui.document, label: model.enabled ? (copy.enabled || "Enabled") : (copy.disabled || "Disabled"), checked: Boolean(model.enabled), disabled: Boolean(model.enableDisabled), attributes: { "data-dialog-action": "toggle-enabled" } });
      content = splitShell(copy.installed || "Installed plugins", pluginNavigation(), model.name || "", status(model), [
        embedded([{ id: "plugin-summary", title: model.name || "", detail: model.description || "", status: model.version || "", control: toggle }]),
        ui.recordSection(copy.assistantSkills || "Skills", (model.skills || []).map((item) => record(item)), { title: copy.none || "No Skills", supporting: copy.noSkillsSupporting || "This plugin has no Skills." }, { appearance: "flush", count: (model.skills || []).length }),
        ui.recordSection(copy.localServers || "Servers", (model.servers || []).map((item) => record(item)), { title: copy.none || "No servers", supporting: copy.noServersSupporting || "This plugin has no servers." }, { appearance: "flush", count: (model.servers || []).length }),
        ...serverOperations(model.serverDetail),
      ], null, [action("review-replacement", copy.reviewReplacement || "Review replacement"), action("remove", copy.remove || "Remove plugin", "danger-secondary")]);
    } else if (state === "Skill") {
      const toggle = ui.Signal.switchControl({ document: ui.document, label: model.enabled ? (copy.enabled || "Enabled") : (copy.disabled || "Disabled"), checked: Boolean(model.enabled), disabled: Boolean(model.enableDisabled), attributes: { "data-dialog-action": "toggle-enabled" } });
      content = splitShell(copy.installed || "Installed plugins", pluginNavigation(), model.name || "", status(model), [
        notice({ id: "skill-guidance", title: copy.skillSafetyTitle || "Loaded only when used", detail: copy.skillSafetyBody || "Packaged instructions load only on activation; passive resources never execute by themselves." }),
        embedded([{ id: "skill-summary", title: model.name || "", detail: model.description || "", control: toggle, content: compactFacts(model.facts || []) }]),
        notice({ id: "instruction-preview", title: copy.instructionPreview || "Instruction preview", detail: model.preview || "", status: copy.preview || "Preview", variant: "info" }),
        ui.recordSection(copy.resources || "Resources", (model.resources || []).map((item) => record(item)), { title: copy.noResources || "No resources", supporting: copy.noResourcesSupporting || "This Skill has no passive resources." }, { appearance: "flush", count: (model.resources || []).length }),
      ]);
    } else if (state === "Server" || state === "Server credential entry") {
      content = splitShell(copy.installed || "Installed plugins", pluginNavigation(), model.name || model.title || "Server", status(model), serverOperations(model));
    } else if (state === "Install review") {
      const credentials = model.credentials || [];
      content = [
        model.nativeProgram ? notice({ id: "native-program", title: copy.nativeTitle || "Native local program", detail: copy.nativeBody || "When enabled, it runs as your user.", status: copy.caution || "Caution", variant: "caution" }) : null,
        notice({ id: "install-summary", title: copy.installSummary || "What will be installed", status: model.status, variant: model.variant, content: flowFacts(model.facts || []) }),
        ui.recordSection(copy.assistantSkills || "Assistant Skills", (model.skills || []).map((item) => record(item)), { title: copy.none || "None", supporting: copy.noSkillsSupporting || "This plugin has no Skills." }, { appearance: "flush", count: (model.skills || []).length }),
        ui.recordSection(copy.localServers || "Local MCP servers", (model.servers || []).map((item) => record(item)), { title: copy.none || "None", supporting: copy.noServersSupporting || "This plugin has no servers." }, { appearance: "flush", count: (model.servers || []).length }),
        credentials.length ? ui.recordSection(copy.secureValues || "Secure values", credentials.map((credential) => credentialRecord(credential, false)), null, { appearance: "flush", count: credentials.length }) : null,
        notice({ id: "package-source", title: copy.packageSource || "Package source", detail: model.sourceSupporting || "", content: flowFacts(model.sourceFacts || []) }),
        ui.recordSection(copy.technicalPackageDetails || "Technical package details", (model.technical || []).map((item) => record(item)), { title: copy.noDiagnostics || "No diagnostics", supporting: copy.noDiagnosticsSupporting || "No technical diagnostics were reported." }, { appearance: "flush", count: (model.technical || []).length }),
        notice({ id: "installed-disabled", title: copy.installedDisabled || "Installed disabled", detail: copy.installedDisabledSupporting || "Add required credentials now or configure them later from the server detail screen." }),
      ].filter(Boolean);
      actions = [action("install-confirm", model.installLabel || copy.installDisabled || "Install disabled", "primary", model.installDisabled !== false)];
    } else if (state === "Remove" || state === "Remove plugin") {
      content = [notice({ id: "remove-summary", title: copy.removeTitle || "Installed plugin will be removed", detail: copy.removeBody || "Its snapshot and components will no longer be available.", status: copy.caution || "Permanent", variant: "error", content: flowFacts(model.facts || []) })];
      actions = [action("remove-confirm", copy.remove || "Remove plugin", "danger-primary")];
    }
    return ui.shell({ id: "agent-plugins-dialog", eyebrow: copy.eyebrow || "Integrations", title: model.title || (state === "Library" ? (copy.title || "Agent plugins") : model.name || state), caption: model.caption, navigationItems: ["Install review", "Remove", "Remove plugin"].includes(state) ? model.navigation : null, navigationLabel: copy.hierarchy || "Plugin hierarchy", feedback: model.feedback || null, content, actions });
  });
})(typeof window !== "undefined" ? window : globalThis);
