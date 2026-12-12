  // REQ-PAP-224 / DET-PAP-198: Agent Plugins management is projection-only.
  // The feature supplies real API data and handlers to the exact shared
  // composition; it never creates feature-owned Dialog anatomy. Issue #1143:
  // the plugin screens render inside Settings (DET-PAP-275).
  const pluginsState = {
    collection: null,
    detail: null,
    review: null,
    route: { screen: 'library' },
    feedback: null,
    probeFeedback: null,
    editingCredentialId: null,
    selectedServerId: null,
    opener: null,
    signingIn: null,
  };

  function pluginRoutePath(route) {
    const parts = ['plugins', route.screen || 'library'];
    for (const key of ['installationId', 'skillId', 'serverId', 'reviewId']) {
      if (route[key]) parts.push(encodeURIComponent(route[key]));
    }
    return '#' + parts.join('/');
  }

  function parsePluginRoute(hash) {
    const parts = String(hash || '').replace(/^#/, '').split('/');
    if (parts[0] !== 'plugins') return null;
    const requested = parts[1] || 'library';
    const screen = ['library', 'review', 'plugin', 'skill', 'server', 'remove'].includes(requested)
      ? requested
      : 'library';
    const route = { screen };
    if (['plugin', 'skill', 'server', 'remove'].includes(screen)) route.installationId = decodeURIComponent(parts[2] || '');
    if (screen === 'skill') route.skillId = decodeURIComponent(parts[3] || '');
    if (screen === 'server') route.serverId = decodeURIComponent(parts[3] || '');
    if (screen === 'review') route.reviewId = decodeURIComponent(parts[2] || '');
    return route;
  }

  function pluginServerState(server) {
    if (!server || !server.state) return 'stopped';
    return typeof server.state === 'string' ? server.state : server.state.state || 'stopped';
  }

  function pluginStatusPresentation(status) {
    const variants = {
      no_tools: ['plugins.noTools', 'caution'], enabled: ['plugins.status.active', 'success'], connected: ['plugins.status.connected', 'success'],
      credential_required: ['plugins.status.needsCredential', 'caution'], waiting_credential: ['plugins.status.needsCredential', 'caution'],
      invalid: ['plugins.status.invalid', 'error'], failed: ['plugins.status.failed', 'error'], crashed: ['plugins.status.failed', 'error'],
      starting: ['plugins.status.starting', 'live'], handshaking: ['plugins.status.handshaking', 'live'], discovering: ['plugins.status.discovering', 'live'],
      reconnecting: ['plugins.status.reconnecting', 'live'], awaiting_authorization: ['plugins.status.signInRequired', 'caution'],
      stopping: ['plugins.status.stopping', 'live'], unsupported: ['plugins.status.unsupported', 'outline'], replacing: ['plugins.status.replacing', 'info'],
      disabled: ['plugins.status.disabled', 'outline'], stopped: ['plugins.status.stopped', 'outline'],
    };
    const selected = variants[String(status || 'disabled')] || variants.disabled;
    return { labelKey: selected[0], variant: selected[1] };
  }

  function pluginSkillControlPresentation(skill, pluginEnabled) {
    return {
      checked: skill?.effective_enabled === true,
      enabled: pluginEnabled === true && skill?.actions?.can_enable === true,
      labelKey: skill?.effective_enabled === true ? 'plugins.enabled' : 'plugins.disabled',
    };
  }

  function pluginServerControlPresentation(server, pluginEnabled) {
    const checked = pluginEnabled === true && server?.preferred_enabled === true;
    return {
      checked,
      enabled: pluginEnabled === true && server?.actions?.can_enable === true,
      labelKey: checked ? 'plugins.enabled' : 'plugins.disabled',
    };
  }

  function pluginProbeFeedbackFor(server, feedback) {
    if (!server || !feedback || feedback.installationId !== server.installation_id || feedback.serverId !== server.server_id) return null;
    return { kind: feedback.kind, message: feedback.message };
  }

  function pluginReviewPresentation(review) {
    const validation = review?.validation || {};
    const skills = review?.skills || [];
    const servers = review?.servers || [];
    const credentials = review?.credentials || [];
    const validSkills = Number.isFinite(validation.valid_skills) ? validation.valid_skills : skills.filter(skill => skill.state === 'valid').length;
    const supportedServers = Number.isFinite(validation.supported_servers) ? validation.supported_servers : servers.filter(server => server.state === 'supported').length;
    const unsupportedServers = Number.isFinite(validation.unsupported_servers) ? validation.unsupported_servers : servers.filter(server => server.state === 'unsupported').length;
    return {
      hasNativeProgram: servers.some(server => server.state === 'supported' && (server.transport === 'stdio' || server.transport == null)),
      status: { key: review?.installable ? 'plugins.validSpec' : 'plugins.status.invalid', variant: review?.installable ? 'success' : 'error', version: review?.version || null },
      validSkills, supportedServers, unsupportedServers,
      requiredCredentials: credentials.filter(credential => credential.required).length,
    };
  }

  function pluginToolAuthorityPresentation(tool) {
    return tool?.annotations?.readOnlyHint === true
      ? { labelKey: 'plugins.readOnly', variant: 'outline' }
      : { labelKey: 'plugins.writes', variant: 'caution' };
  }

  function mergePluginServerProjection(detail, server) {
    if (!detail?.summary || !Array.isArray(detail.servers) || !server) return detail;
    return { ...detail, servers: detail.servers.map(current => current.installation_id === server.installation_id && current.server_id === server.server_id ? server : current) };
  }

  window.PapyrusAgentPluginsPresentation = {
    routePath: pluginRoutePath,
    parseRoute: parsePluginRoute,
    serverState: pluginServerState,
    statusPresentation: pluginStatusPresentation,
    skillControlPresentation: pluginSkillControlPresentation,
    serverControlPresentation: pluginServerControlPresentation,
    probeFeedbackFor: pluginProbeFeedbackFor,
    reviewPresentation: pluginReviewPresentation,
    toolAuthorityPresentation: pluginToolAuthorityPresentation,
    mergeServerProjection: mergePluginServerProjection,
    closePath: Signal.materialIcon().firstElementChild.getAttribute('d'),
  };

  function pluginAuthor(author) {
    if (!author) return t('plugins.unknownOwner');
    if (typeof author === 'string') return author;
    return author.name || author.email || t('plugins.unknownOwner');
  }

  function pluginVersion(summary) { return summary.version ? 'v' + summary.version : t('plugins.versionUnknown'); }
  function pluginByteSize(bytes) {
    const value = Number(bytes) || 0;
    if (value < 1024) return value + ' B';
    if (value < 1024 * 1024) return (value / 1024).toFixed(1) + ' KiB';
    return (value / (1024 * 1024)).toFixed(1) + ' MiB';
  }

  async function refreshPluginCollection() {
    pluginsState.collection = await api('/plugins');
    return pluginsState.collection;
  }

  async function loadPluginDetail(installationId) {
    await refreshPluginCollection();
    pluginsState.detail = await api('/plugins/' + encodeURIComponent(installationId));
    return pluginsState.detail;
  }

  function pluginCopy() {
    return {
      signIn: t('plugins.signIn'), disconnect: t('plugins.disconnect'), eyebrow: t('plugins.eyebrow'), breadcrumb: t('plugins.breadcrumb'), safetyTitle: t('plugins.safetyTitle'), safetyBody: t('plugins.safetyBody'),
      installed: t('plugins.installed'), installedTitle: t('plugins.installed'), installedSupporting: t('plugins.safetyTitle'), attention: t('plugins.attention'), attentionSupporting: t('plugins.noAttention'),
      empty: t('plugins.empty'), emptyBody: t('plugins.emptyBody'), noAttention: t('plugins.noAttention'), noAttentionSupporting: t('plugins.noAttention'), install: t('plugins.install'),
      enabled: t('plugins.enabled'), disabled: t('plugins.disabled'), skills: t('plugins.skills'), servers: t('plugins.servers'), assistantSkills: t('plugins.assistantSkills'), localServers: t('plugins.localServers'),
      noSkills: t('plugins.assistantSkills'), noSkillsSupporting: t('plugins.none'), noServers: t('plugins.localServers'), noServersSupporting: t('plugins.none'), runtimeDetails: t('plugins.runtimeDetails'),
      reviewReplacement: t('plugins.reviewReplacement'), remove: t('plugins.remove'), skillSafetyTitle: t('plugins.skillSafetyTitle'), skillSafetyBody: t('plugins.skillSafetyBody'), instructionPreview: t('plugins.instructionPreview'), preview: t('plugins.preview'), resources: t('plugins.resources'), noResources: t('plugins.resources'), noResourcesSupporting: t('plugins.none'),
      testConnection: t('plugins.testConnection'), secureValues: t('plugins.secureValues'), credentialName: t('plugins.credentialName'), secretValue: t('plugins.secretValue'), secretNeverShown: t('plugins.secretNeverShown'), discardChange: t('plugins.discardChange'), saveCredential: t('plugins.storeCredential'), changeCredential: t('plugins.replaceCredential'), addCredential: t('plugins.addCredential'), removeCredential: t('action.remove'),
      discoveredTools: t('plugins.tools'), available: t('plugins.status.available'), off: t('plugins.status.disabled'), noTools: t('plugins.noTools'), noToolsSupporting: t('plugins.noTools'),
      connectionTest: t('plugins.connectionTest'), connectionBlocked: t('plugins.connectionBlocked'), connectionEditing: t('plugins.connectionEditing'), connectionReady: t('plugins.connectionReady'),
      toolsBlocked: t('plugins.toolsBlocked'), toolsBlockedSupporting: t('plugins.toolsBlockedSupporting'),
      startServer: t('plugins.startServer'), stopServer: t('plugins.stopServer'),
      privacyShieldExclude: t('plugins.privacyShieldExclude'), privacyShieldExcludeDetail: t('plugins.privacyShieldExcludeDetail'), privacyShieldExcluded: t('plugins.privacyShieldExcluded'), privacyShieldProtected: t('plugins.privacyShieldProtected'),
      skillGated: t('plugins.skillGated'), skillGatedDetail: t('plugins.skillGatedDetail'), skillGatedOn: t('plugins.skillGatedOn'), skillGatedOff: t('plugins.skillGatedOff'),
      nativeTitle: t('plugins.nativeTitle'), nativeBody: t('plugins.nativeBody'), installSummary: t('plugins.installSummary'), technicalPackageDetails: t('plugins.technicalPackageDetails'), none: t('plugins.none'),
      removeTitle: t('plugins.removeTitle'), removeBody: t('plugins.removeBody'),
    };
  }

  function pluginNavigation(detail, child) {
    if (!detail) return [];
    const items = [
      { label: t('plugins.all'), onClick: () => goPlugins({ screen: 'library' }) },
      { label: detail.summary.name, onClick: () => goPlugins({ screen: 'plugin', installationId: detail.summary.installation_id }), current: !child },
    ];
    if (child) items.push({ label: child, current: true });
    return items;
  }

  function statusModel(status) {
    const presentation = pluginStatusPresentation(status);
    return { status: t(presentation.labelKey), variant: presentation.variant };
  }

  function pluginLibraryItems(selectedInstallationId) {
    const collection = pluginsState.collection || { items: [] };
    return collection.items.map(summary => ({
      id: summary.installation_id, title: summary.name,
      detail: [summary.skill_count ? t('plugins.skillsCount', { count: summary.skill_count }) : null, summary.server_count ? t('plugins.serversCount', { count: summary.server_count }) : null, summary.credential_count ? summary.configured_credential_count + ' / ' + summary.credential_count + ' ' + t('plugins.credentials').toLowerCase() : null].filter(Boolean).join(' · '),
      ...statusModel(summary.status), selected: summary.installation_id === selectedInstallationId,
      action: { name: 'view-plugin', label: t('plugins.viewPlugin'), data: { installationId: summary.installation_id } },
    }));
  }

  function pluginLibraryModel() {
    const collection = pluginsState.collection || { items: [] };
    return {
      state: 'Library', title: t('plugins.title'), copy: pluginCopy(), items: pluginLibraryItems(),
      attentionItems: pluginLibraryItems().filter(item => collection.items.find(summary => summary.installation_id === item.id)?.status !== 'enabled'),
    };
  }

  function pluginDetailModel() {
    const detail = pluginsState.detail; const summary = detail.summary;
    const model = statusModel(summary.status);
    const selectedServer = detail.servers.find(server => server.server_id === pluginsState.selectedServerId) || detail.servers[0] || null;
    pluginsState.selectedServerId = selectedServer?.server_id || null;
    return {
      state: 'Plugin', title: summary.name, name: summary.name, description: summary.description || t('plugins.noDescription'), version: pluginVersion(summary), enabled: summary.enabled,
      enableDisabled: !detail.actions.can_enable, ...model, copy: pluginCopy(), navigation: pluginNavigation(detail),
      pluginItems: pluginLibraryItems(summary.installation_id), installationId: summary.installation_id,
      onEnabledChange: enabled => updatePluginEnabled(summary, enabled), onError: error => renderPluginError(error), replaceDisabled: !detail.actions.can_replace,
      skills: detail.skills.map(skill => ({ id: skill.directory_id, title: skill.name || skill.directory_id, detail: skill.description || skill.preview, status: skill.effective_enabled ? t('plugins.status.available') : t('plugins.status.disabled'), variant: skill.effective_enabled ? 'success' : 'outline', action: { name: 'view-skill', label: t('plugins.viewSkill'), data: { skillId: skill.directory_id } } })),
      servers: detail.servers.map(server => {
        const current = server.server_id === selectedServer?.server_id;
        return { id: server.server_id, title: server.server_id, detail: t('plugins.serverSummary', { tools: server.tool_count, calls: server.calls }), ...statusModel(pluginServerState(server)), action: current ? null : { name: 'view-server', label: t('plugins.viewServer'), data: { serverId: server.server_id } } };
      }),
      serverDetail: selectedServer ? pluginServerProjection(selectedServer) : null,
    };
  }

  function pluginSkillModel() {
    const detail = pluginsState.detail; const skill = detail.skills.find(item => item.directory_id === pluginsState.route.skillId);
    if (!skill) return null;
    const control = pluginSkillControlPresentation(skill, detail.summary.enabled);
    return {
      state: 'Skill', title: skill.name || skill.directory_id, name: skill.name || skill.directory_id, description: skill.description || skill.preview,
      enabled: control.checked, enableDisabled: !control.enabled, onEnabledChange: enabled => updateSkillEnabled(skill, enabled), onError: error => renderPluginError(error),
      status: skill.effective_enabled ? t('plugins.status.available') : t('plugins.status.disabled'), variant: skill.effective_enabled ? 'success' : 'outline',
      copy: pluginCopy(), navigation: pluginNavigation(detail, skill.name || skill.directory_id), preview: skill.preview,
      pluginItems: pluginLibraryItems(detail.summary.installation_id),
      facts: [[t('plugins.owner'), detail.summary.name], [t('plugins.invocation'), '/' + skill.directory_id], [t('plugins.resources'), String(skill.resources.length)], [t('plugins.format'), 'Agent Skills']],
      resources: skill.resources.map(resource => ({ title: resource.relative_path, detail: String(resource.kind) + ' · ' + pluginByteSize(resource.bytes) })),
    };
  }

  function pluginCredentialModel(credential) {
    return {
      id: credential.credential_id, label: credential.label, deliveryName: credential.delivery_name, description: credential.description || t('plugins.credentialSecurity'),
      configured: credential.configured, editing: pluginsState.editingCredentialId === credential.credential_id,
      canEdit: credential.actions?.can_add === true || credential.actions?.can_replace === true,
      canRemove: credential.actions?.can_remove === true,
      status: credential.configured ? t('plugins.status.configured') : credential.required ? t('plugins.status.required') : t('plugins.status.optional'),
      variant: credential.configured ? 'success' : credential.required ? 'caution' : 'outline',
    };
  }

  function pluginServerProjection(server) {
    const detail = pluginsState.detail; const state = pluginServerState(server); const control = pluginServerControlPresentation(server, detail.summary.enabled); const feedback = pluginProbeFeedbackFor(server, pluginsState.probeFeedback);
    const credentials = server.credentials.map(pluginCredentialModel);
    const missingRequired = credentials.some(credential => credential.variant === 'caution' && !credential.configured);
    const credentialEditing = credentials.some(credential => credential.editing);
    return {
      id: server.server_id, name: server.server_id, stateTitle: t('plugins.serverStateTitle.' + state), stateSupporting: server.unavailable_on_platform ? t('plugins.serverState.localUnavailableOnPlatform') : (server.diagnostic?.message || t('plugins.serverState.' + state)),
      enabled: control.checked, enableDisabled: !control.enabled, excludeFromPrivacyShield: Boolean(server.exclude_from_privacy_shield), skillGated: Boolean(server.skill_gated), ...statusModel(state), feedback,
      canSignIn: server.can_sign_in, signedIn: server.signed_in,
      signingIn: pluginsState.signingIn === server.installation_id + '/' + server.server_id,
      missingRequired, testDisabled: !server.actions.can_test || feedback?.kind === 'live' || missingRequired || credentialEditing,
      facts: [[t('plugins.transport'), server.transport], ...(server.endpoint ? [[t('plugins.endpoint'), server.endpoint]] : []), [t('plugins.tools'), String(server.tool_count)], [t('plugins.calls'), String(server.calls)], [t('plugins.successes'), String(server.successes)], [t('plugins.failures'), String(server.failures)]],
      credentials, toolsAvailable: state === 'connected',
      tools: server.tools.map(tool => {
        const authority = pluginToolAuthorityPresentation(tool);
        return { title: tool.title || tool.name, detail: tool.description || t('plugins.noDescription'), status: t(authority.labelKey), variant: authority.variant };
      }),
    };
  }

  function pluginServerModel() {
    const detail = pluginsState.detail; const server = detail.servers.find(item => item.server_id === pluginsState.route.serverId);
    if (!server) return null;
    pluginsState.selectedServerId = server.server_id;
    return { ...pluginDetailModel(), combinedPlugin: true };
  }

  function activePluginServer() {
    const serverId = pluginsState.route.screen === 'server' ? pluginsState.route.serverId : pluginsState.selectedServerId;
    return pluginsState.detail?.servers.find(item => item.server_id === serverId) || pluginsState.detail?.servers[0] || null;
  }

  function pluginReviewModel() {
    const review = pluginsState.review; const presentation = pluginReviewPresentation(review); const replacement = Boolean(review.replacement_installation_id);
    return {
      state: 'Install review', eyebrow: replacement ? t('plugins.replaceEyebrow') : t('plugins.installEyebrow'),
      title: replacement ? t('plugins.reviewReplacementNamed', { name: review.name || review.source_display_name }) : review.name ? t('plugins.reviewNamed', { name: review.name }) : t('plugins.review'),
      caption: [review.source_display_name, review.version, pluginAuthor(review.author)].filter(Boolean).join(' · '),
      copy: pluginCopy(), nativeProgram: presentation.hasNativeProgram, status: t(presentation.status.key), variant: presentation.status.variant,
      facts: [[t('plugins.skills'), String(presentation.validSkills)], [t('plugins.localServers'), String(presentation.supportedServers)], [t('plugins.credentials'), t('plugins.requiredCount', { count: presentation.requiredCredentials })], [t('plugins.persistentData'), presentation.supportedServers ? t('plugins.dedicatedFolder') : t('plugins.none')]],
      skills: review.skills.map(skill => ({ title: skill.name || skill.component_id, detail: skill.description || t(pluginStatusPresentation(skill.state).labelKey), ...statusModel(skill.state) })),
      servers: review.servers.map(server => ({ title: server.name || server.component_id, detail: server.description || (server.state === 'supported' ? t('plugins.stdioServer') : t(pluginStatusPresentation(server.state).labelKey)), ...statusModel(server.state) })),
      credentials: review.credentials.map(pluginCredentialModel),
      sourceSupporting: review.source_display_name,
      sourceFacts: [[t('plugins.location'), review.resolved_location], [t('plugins.content'), review.content_id.slice(0, 12)], [t('plugins.packageSize'), pluginByteSize(review.total_bytes)]],
      technical: [{ title: t('plugins.manifestSchema'), detail: 'https://agent-plugins.org/schemas/1.0.0/plugin.schema.json' }, { title: t('plugins.content'), detail: review.content_id }, { title: t('plugins.packageSize'), detail: pluginByteSize(review.total_bytes) }, ...review.diagnostics.map(item => ({ title: item.code, detail: item.message }))],
      installLabel: replacement ? t('plugins.confirmReplacement') : t('plugins.install'), installDisabled: !review.can_install,
    };
  }

  function pluginRemovalModel() {
    const detail = pluginsState.detail;
    return { state: 'Remove plugin', eyebrow: t('plugins.removeEyebrow'), title: t('plugins.removeNamed', { name: detail.summary.name }), copy: pluginCopy(), navigation: pluginNavigation(detail, t('plugins.remove')), facts: [[t('plugins.plugin'), detail.summary.name + ' ' + pluginVersion(detail.summary)], [t('plugins.skills'), String(detail.skills.length)], [t('plugins.servers'), String(detail.servers.length)]] };
  }

  function activePluginModel() {
    let model = null;
    if (pluginsState.route.screen === 'library') model = pluginLibraryModel();
    else if (pluginsState.route.screen === 'review') model = pluginReviewModel();
    else if (pluginsState.route.screen === 'plugin') model = pluginDetailModel();
    else if (pluginsState.route.screen === 'skill') model = pluginSkillModel();
    else if (pluginsState.route.screen === 'server') model = pluginServerModel();
    else if (pluginsState.route.screen === 'remove') model = pluginRemovalModel();
    return model ? { ...model, feedback: model.feedback || pluginsState.feedback } : null;
  }

  function renderPluginError(error) {
    if (pluginsState.route.screen === 'server' || (pluginsState.route.screen === 'plugin' && activePluginServer())) {
      const server = activePluginServer();
      pluginsState.probeFeedback = { installationId: pluginsState.route.installationId, serverId: server?.server_id, kind: 'error', message: error.message };
    } else {
      pluginsState.feedback = { kind: 'error', text: error.message };
    }
    renderAgentPluginComposition();
  }

  function agentPluginActions(model) {
    const run = action => async context => {
      try {
        if (action === 'install') return selectPluginFolder();
        if (action === 'view-plugin') return goPlugins({ screen: 'plugin', installationId: context.dataset.installationId });
        if (action === 'view-skill') return goPlugins({ screen: 'skill', installationId: pluginsState.detail.summary.installation_id, skillId: context.dataset.skillId });
        if (action === 'view-server' && pluginsState.route.screen === 'plugin') { pluginsState.selectedServerId = context.dataset.serverId; pluginsState.editingCredentialId = null; return renderAgentPluginComposition(); }
        if (action === 'view-server') return goPlugins({ screen: 'server', installationId: pluginsState.detail.summary.installation_id, serverId: context.dataset.serverId });
        if (action === 'toggle-enabled') return model.onEnabledChange?.(context.checked);
        if (action === 'toggle-server-enabled') return updateServerEnabled(activePluginServer(), context.checked == null ? context.dataset.enabled === 'true' : context.checked);
        if (action === 'toggle-server-shield-exclusion') return updateServerShieldExclusion(activePluginServer(), Boolean(context.checked));
        if (action === 'toggle-server-skill-gated') return updateServerSkillGated(activePluginServer(), Boolean(context.checked));
        if (action === 'review-replacement') return selectPluginReplacement();
        if (action === 'remove') return goPlugins({ screen: 'remove', installationId: pluginsState.detail.summary.installation_id });
        if (action === 'test') return probePluginServer();
        if (action === 'sign-in') return authorizePluginServer();
        if (action === 'disconnect') return disconnectPluginServer();
        if (action === 'credential-edit') { pluginsState.editingCredentialId = context.dataset.credentialId; return renderAgentPluginComposition(); }
        if (action === 'credential-cancel') { pluginsState.editingCredentialId = null; return renderAgentPluginComposition(); }
        if (action === 'credential-save') return savePluginCredential(context.dataset.credentialId, context.value);
        if (action === 'credential-remove') return removePluginCredential(context.dataset.credentialId);
        if (action === 'install-confirm') return installPluginReview();
        if (action === 'remove-confirm') return removePlugin();
      } catch (error) { renderPluginError(error); }
    };
    return Object.fromEntries(['install', 'view-plugin', 'view-skill', 'view-server', 'toggle-enabled', 'toggle-server-enabled', 'toggle-server-shield-exclusion', 'toggle-server-skill-gated', 'review-replacement', 'remove', 'test', 'sign-in', 'disconnect', 'credential-edit', 'credential-cancel', 'credential-save', 'credential-remove', 'install-confirm', 'remove-confirm'].map(action => [action, run(action)]));
  }

  function renderAgentPluginComposition() {
    if (!activePluginModel()) throw new Error(t('plugins.routeMissing'));
    settingsPages.rerender('plugins');
  }
  settingsPages.owners.plugins = {
    model() {
      const model = activePluginModel();
      return {
        plugins: { items: pluginLibraryItems() },
        pluginView: model && model.state !== 'Library' ? { state: model.state, model } : null,
        // Leaving an install review through the breadcrumb cancels it, as its Close did.
        onPluginsBack: () => pluginsState.route.screen === 'review' ? cancelPluginReview() : goPlugins({ screen: 'library' }),
        feedback: model ? model.feedback || null : null,
      };
    },
    actions() {
      return { ...agentPluginActions(activePluginModel() || {}),
        'open-plugin': ({ dataset }) => goPlugins({ screen: 'plugin', installationId: dataset.pluginId }),
        'install-plugin': async () => { try { await selectPluginFolder(); } catch (error) { renderPluginError(error); } },
      };
    },
    // goPlugins sets the route before it opens Settings; a plain page visit
    // starts at the list.
    async open() {
      pluginsState.collection = null;
      await renderCurrentPluginRoute();
    },
    async close() {
      if (pluginsState.review) {
        try { await api('/plugin-reviews/' + encodeURIComponent(pluginsState.review.review_id), { method: 'DELETE' }); } catch (_) { /* The server expires an abandoned review. */ }
        pluginsState.review = null;
      }
      if (parsePluginRoute(location.hash)) history.replaceState(null, '', location.pathname + location.search);
      pluginsState.route = { screen: 'library' };
      window.dispatchEvent(new Event('papyrus:plugin-authoring-changed'));
    },
  };

  async function updatePluginEnabled(summary, enabled) {
    pluginsState.detail = await api('/plugins/' + encodeURIComponent(summary.installation_id) + '/enabled', { method: 'PUT', body: JSON.stringify({ revision: pluginsState.collection.revision, enabled }) });
    await refreshPluginCollection(); renderAgentPluginComposition();
  }

  async function updateSkillEnabled(skill, enabled) {
    pluginsState.detail = await api('/plugins/' + encodeURIComponent(skill.installation_id) + '/skills/' + encodeURIComponent(skill.directory_id) + '/enabled', { method: 'PUT', body: JSON.stringify({ revision: pluginsState.collection.revision, enabled }) });
    await refreshPluginCollection(); renderAgentPluginComposition();
  }

  async function updateServerEnabled(server, enabled) {
    pluginsState.detail = await api('/plugins/' + encodeURIComponent(server.installation_id) + '/servers/' + encodeURIComponent(server.server_id) + '/enabled', { method: 'PUT', body: JSON.stringify({ revision: pluginsState.collection.revision, enabled }) });
    await refreshPluginCollection(); renderAgentPluginComposition();
  }

  async function updateServerShieldExclusion(server, exclude) {
    pluginsState.detail = await api('/plugins/' + encodeURIComponent(server.installation_id) + '/servers/' + encodeURIComponent(server.server_id) + '/privacy-shield-exclusion', { method: 'PUT', body: JSON.stringify({ revision: pluginsState.collection.revision, exclude: Boolean(exclude) }) });
    await refreshPluginCollection(); renderAgentPluginComposition();
  }

  async function updateServerSkillGated(server, skillGated) {
    pluginsState.detail = await api('/plugins/' + encodeURIComponent(server.installation_id) + '/servers/' + encodeURIComponent(server.server_id) + '/skill-gated', { method: 'PUT', body: JSON.stringify({ revision: pluginsState.collection.revision, skill_gated: Boolean(skillGated) }) });
    await refreshPluginCollection(); renderAgentPluginComposition();
  }

  async function selectPluginFolder() {
    pluginsState.feedback = null;
    renderAgentPluginComposition();
    try {
      const review = await api('/plugin-reviews', { method: 'POST' });
      if (!review) return;
      pluginsState.review = review; await goPlugins({ screen: 'review', reviewId: review.review_id });
    } catch (error) { if (!/User canceled|User cancelled|-128/.test(error.message)) renderPluginError(error); }
  }

  async function selectPluginReplacement() {
    const installationId = pluginsState.detail?.summary.installation_id; if (!installationId) return;
    const review = await api('/plugins/' + encodeURIComponent(installationId) + '/replacement-reviews', { method: 'POST' });
    if (!review) return;
    pluginsState.review = review; await goPlugins({ screen: 'review', reviewId: review.review_id });
  }

  async function cancelPluginReview() {
    if (pluginsState.review) {
      try { await api('/plugin-reviews/' + encodeURIComponent(pluginsState.review.review_id), { method: 'DELETE' }); } catch (error) { renderPluginError(error); return; }
      pluginsState.review = null;
    }
    await refreshPluginCollection(); goPlugins({ screen: 'library' });
  }

  async function installPluginReview() {
    const review = pluginsState.review; if (!review) return;
    const endpoint = review.replacement_installation_id ? '/replace' : '/install';
    const options = review.replacement_installation_id ? { method: 'POST', body: JSON.stringify({ revision: pluginsState.collection.revision }) } : { method: 'POST' };
    const detail = await api('/plugin-reviews/' + encodeURIComponent(review.review_id) + endpoint, options);
    pluginsState.review = null; pluginsState.detail = detail; await refreshPluginCollection();
    goPlugins({ screen: 'plugin', installationId: detail.summary.installation_id }, true, true);
  }

  async function probePluginServer() {
    const server = activePluginServer(); if (!server) return;
    pluginsState.probeFeedback = { installationId: server.installation_id, serverId: server.server_id, message: t('plugins.testing'), kind: 'live' };
    renderAgentPluginComposition();
    try {
      const probed = await api('/plugins/' + encodeURIComponent(server.installation_id) + '/servers/' + encodeURIComponent(server.server_id) + '/probe', { method: 'POST' });
      pluginsState.detail = mergePluginServerProjection(pluginsState.detail, probed);
      pluginsState.probeFeedback = { installationId: probed.installation_id, serverId: probed.server_id, message: t('plugins.testComplete'), kind: 'success' };
    } catch (error) {
      pluginsState.probeFeedback = { installationId: server.installation_id, serverId: server.server_id, message: error.message, kind: 'error' };
    }
    renderAgentPluginComposition();
  }

  async function authorizePluginServer() {
    const server = activePluginServer(); if (!server || pluginsState.signingIn) return;
    const identity = server.installation_id + '/' + server.server_id;
    pluginsState.signingIn = identity;
    pluginsState.probeFeedback = { installationId: server.installation_id, serverId: server.server_id, message: t('plugins.signingIn'), kind: 'live' };
    renderAgentPluginComposition();
    try {
      const result = await api('/plugins/' + encodeURIComponent(server.installation_id) + '/servers/' + encodeURIComponent(server.server_id) + '/authorize', { method: 'POST', body: JSON.stringify({ revision: pluginsState.collection.revision }) });
      if (pluginsState.detail?.summary.installation_id === server.installation_id && pluginsState.signingIn === identity) {
        pluginsState.detail = result.detail; pluginsState.probeFeedback = { installationId: server.installation_id, serverId: server.server_id, message: result.notice, kind: 'live' };
        await refreshPluginCollection();
      }
    } catch (error) {
      if (pluginsState.signingIn === identity) pluginsState.probeFeedback = { installationId: server.installation_id, serverId: server.server_id, message: error.message, kind: 'error' };
    } finally {
      if (pluginsState.signingIn === identity) pluginsState.signingIn = null;
      await refreshPluginCollection();
      renderAgentPluginComposition();
    }
  }

  async function disconnectPluginServer() {
    const server = activePluginServer(); if (!server) return;
    pluginsState.signingIn = null; pluginsState.probeFeedback = null;
    const result = await api('/plugins/' + encodeURIComponent(server.installation_id) + '/servers/' + encodeURIComponent(server.server_id) + '/disconnect', { method: 'POST', body: JSON.stringify({ revision: pluginsState.collection.revision }) });
    if (pluginsState.detail?.summary.installation_id === server.installation_id) {
      pluginsState.detail = result.detail; pluginsState.probeFeedback = { installationId: server.installation_id, serverId: server.server_id, message: result.notice, kind: 'live' };
    }
    await refreshPluginCollection(); renderAgentPluginComposition();
  }

  let pluginRefreshBusy = false;
  setInterval(async () => {
    if (pluginRefreshBusy || !settingsPages.isOpen('plugins') || !pluginsState.detail || pluginsState.editingCredentialId || !['plugin', 'server'].includes(pluginsState.route.screen)) return;
    pluginRefreshBusy = true;
    const identity = pluginsState.detail.summary.installation_id;
    try {
      const detail = await api('/plugins/' + encodeURIComponent(identity));
      if (settingsPages.isOpen('plugins') && pluginsState.detail?.summary.installation_id === identity && !pluginsState.editingCredentialId && JSON.stringify(detail) !== JSON.stringify(pluginsState.detail)) {
        const collection = await api('/plugins');
        if (settingsPages.isOpen('plugins') && pluginsState.detail?.summary.installation_id === identity && !pluginsState.editingCredentialId) {
          pluginsState.detail = detail; pluginsState.collection = collection; renderAgentPluginComposition();
        }
      }
    } catch { /* Existing state remains visible during an interrupted UI request. */ }
    finally { pluginRefreshBusy = false; }
  }, 2000);

  function currentPluginCredential(id) {
    if (pluginsState.route.screen === 'review') {
      return pluginsState.review?.credentials.find(item => item.credential_id === id);
    }
    const server = activePluginServer();
    return server?.credentials.find(item => item.credential_id === id);
  }

  async function savePluginCredential(id, value) {
    const credential = currentPluginCredential(id); if (!credential) return;
    if (!value) { renderPluginError(new Error(t('plugins.credentialMissing'))); return; }
    if (pluginsState.route.screen === 'review') {
      pluginsState.review = await api('/plugin-reviews/' + encodeURIComponent(pluginsState.review.review_id) + '/servers/' + encodeURIComponent(credential.server_id) + '/credentials/' + encodeURIComponent(id), { method: 'PUT', body: JSON.stringify({ value }) });
      pluginsState.editingCredentialId = null; renderAgentPluginComposition(); return;
    }
    pluginsState.detail = await api('/plugins/' + encodeURIComponent(credential.installation_id) + '/servers/' + encodeURIComponent(credential.server_id) + '/credentials/' + encodeURIComponent(id), { method: 'PUT', body: JSON.stringify({ value }) });
    pluginsState.editingCredentialId = null; await refreshPluginCollection(); renderAgentPluginComposition();
  }

  async function removePluginCredential(id) {
    const credential = currentPluginCredential(id); if (!credential || pluginsState.route.screen === 'review') return;
    pluginsState.detail = await api('/plugins/' + encodeURIComponent(credential.installation_id) + '/servers/' + encodeURIComponent(credential.server_id) + '/credentials/' + encodeURIComponent(id), { method: 'DELETE' });
    pluginsState.editingCredentialId = null; await refreshPluginCollection(); renderAgentPluginComposition();
  }

  async function removePlugin() {
    const detail = pluginsState.detail;
    await api('/plugins/' + encodeURIComponent(detail.summary.installation_id) + '/remove', { method: 'POST', body: JSON.stringify({ revision: pluginsState.collection.revision, plugin_name: detail.summary.name, retain_data: false, retain_credentials: false }) });
    pluginsState.detail = null; await refreshPluginCollection(); goPlugins({ screen: 'library' }, true, true);
  }

  async function renderCurrentPluginRoute() {
    const route = pluginsState.route;
    if (route.screen === 'library') { if (!pluginsState.collection) await refreshPluginCollection(); return renderAgentPluginComposition(); }
    if (route.screen === 'review') {
      if (!pluginsState.review || pluginsState.review.review_id !== route.reviewId) pluginsState.review = await api('/plugin-reviews/' + encodeURIComponent(route.reviewId));
      return renderAgentPluginComposition();
    }
    if (route.installationId && pluginsState.detail?.summary?.installation_id !== route.installationId) await loadPluginDetail(route.installationId);
    return renderAgentPluginComposition();
  }

  async function goPlugins(route, push = true, replace = false) {
    pluginsState.route = route; pluginsState.feedback = null; pluginsState.probeFeedback = null; pluginsState.editingCredentialId = null; pluginsState.selectedServerId = null;
    if (push) history[replace ? 'replaceState' : 'pushState']({ agentPlugins: route }, '', pluginRoutePath(route));
    try {
      if (!settingsPages.isOpen('plugins')) return await headerHooks.settingsPage('plugins');
      await renderCurrentPluginRoute();
    } catch (error) { renderPluginError(error); }
  }

  headerHooks.plugins = () => goPlugins({ screen: 'library' });
  headerHooks.openPlugin = (installationId) => goPlugins(installationId ? { screen: 'plugin', installationId } : { screen: 'library' });
  window.addEventListener('popstate', event => {
    const route = event.state?.agentPlugins || parsePluginRoute(location.hash);
    if (route) goPlugins(route, false);
    else if (settingsPages.isOpen('plugins')) goPlugins({ screen: 'library' }, false);
  });
