// GENERATED from design-system/dialogs/settings-dialog.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
// REQ-PAP-280 / DET-PAP-275: shared Settings anatomy; no credential values.
(function registerSettings(root) {
  'use strict';
  // Sizes in units of 1,024, so a 10 GiB space reads 10 GB (DET-PAP-373).
  function vaultSize(bytes, locale) {
    const units = ['B', 'KB', 'MB', 'GB', 'TB'];
    let value = Number(bytes) || 0, unit = 0;
    while (value >= 1024 && unit < units.length - 1) { value /= 1024; unit += 1; }
    return value.toLocaleString(locale || undefined, { maximumFractionDigits: unit ? 1 : 0 }) + ' ' + units[unit];
  }
  // REQ-PAP-375 / DET-PAP-373 (issue #1563): the one derivation of a running
  // backup's indicator, shared by the full render and the in-place update.
  // Determinate whenever the amount is known; indeterminate only while it is
  // not yet known and while finishing.
  function vaultProgressView(model) {
    const vault = (model && model.vault) || {};
    if (vault.state !== 'on' || !vault.running) return null;
    const copy = model.copy || {};
    const text = (key, fallback) => copy[key] || fallback;
    const locale = model.locale || undefined;
    const progress = vault.progress || { phase: 'checking', done: 0, total: 0 };
    const phase = ['checking', 'sending', 'finishing'].includes(progress.phase) ? progress.phase : 'checking';
    const total = Math.max(0, Number(progress.total) || 0);
    const done = Math.max(0, Math.min(Number(progress.done) || 0, total));
    const fill = (template, values) => String(template).replace(/\{(\w+)\}/g, (match, name) => (values[name] == null ? match : String(values[name])));
    const count = (value) => Number(value).toLocaleString(locale);
    const known = total > 0 && phase !== 'finishing';
    let label;
    if (phase === 'finishing') label = text('vaultProgressFinishing', 'Finishing');
    else if (!known) label = text('vaultProgressPreparing', 'Checking your library');
    else if (phase === 'sending') label = fill(text('vaultProgressSending', 'Sending · {done} of {total}'), { done: vaultSize(done, locale), total: vaultSize(total, locale) });
    else {
      const files = text('vaultFileCount', null);
      label = fill(text('vaultProgressChecking', 'Checking your library · {done} of {files}'), {
        done: count(done),
        files: typeof files === 'function' ? files(total) : count(total) + ' ' + (total === 1 ? 'file' : 'files'),
      });
    }
    return { phase, label, value: known ? done : null, max: known ? total : null };
  }
  // REQ-PAP-375 / DET-PAP-373 (issue #1566): a restore's indicator, from the
  // confirmation (the page's own restoring flag) until Papyrus starts again.
  function vaultRestoreView(model) {
    const vault = (model && model.vault) || {};
    const progress = vault.restore_progress || (vault.restoring ? { phase: 'restoring', done: 0, total: 0 } : null);
    if (!progress) return null;
    const copy = model.copy || {};
    const text = (key, fallback) => copy[key] || fallback;
    const locale = model.locale || undefined;
    const fill = (template, values) => String(template).replace(/\{(\w+)\}/g, (match, name) => (values[name] == null ? match : String(values[name])));
    const phase = progress.phase === 'switching' ? 'switching' : 'restoring';
    const total = Math.max(0, Number(progress.total) || 0);
    const done = Math.max(0, Math.min(Number(progress.done) || 0, total));
    const known = phase === 'restoring' && total > 0;
    const label = phase === 'switching' ? text('vaultRestoreSwitching', 'Switching libraries')
      : known ? fill(text('vaultRestoreRestoring', 'Restoring · {done} of {total}'), { done: vaultSize(done, locale), total: vaultSize(total, locale) })
      : text('vaultRestorePreparing', 'Restoring your library');
    return { phase, label, value: known ? done : null, max: known ? total : null };
  }
  // Updates the mounted indicators in place, so a poll does not restart their
  // sweep (DET-PAP-341). Returns false when the page has to render again:
  // a compatible indicator is missing, or one is mounted that should not be.
  function vaultProgressUpdate(container, model, Signal) {
    const pairs = [[vaultProgressView(model), '[data-vault-backup-progress]'], [vaultRestoreView(model), '[data-vault-restore-progress]']];
    const found = pairs.map(([view, selector]) => [view, container && container.querySelector ? container.querySelector(selector) : null]);
    for (const [view, mounted] of found) {
      if (!view && mounted) return false;
      if (view && (!mounted || !Signal || !Signal.progress || !Signal.progress.update)) return false;
    }
    for (const [view, mounted] of found) {
      if (view && !Signal.progress.update(mounted, { label: view.label, value: view.value, max: view.max, attributes: { 'aria-label': view.label, 'data-phase': view.phase } })) return false;
    }
    return true;
  }
  root.PapyrusSettingsVault = Object.freeze({ progressView: vaultProgressView, restoreView: vaultRestoreView, update: vaultProgressUpdate });
  root.PapyrusSignalDialogs.register('settings-dialog', function renderSettings(options) {
    const ui = root.PapyrusSignalDialogKit.create(options), model = options.model || {}, copy = model.copy || {};
    const text = (key, fallback) => copy[key] || fallback;
    const pages = [
      { key: 'models', title: text('models', 'AI defaults'), scope: 'current' },
      { key: 'default-style', title: text('defaultStyle', 'Default style'), scope: 'current' },
      { key: 'shared-ai', title: text('sharedAi', 'Shared AI keys'), scope: 'current' },
      { key: 'preparation', title: text('preparation', 'Library preparation'), scope: 'current' },
      { key: 'usage', title: text('usage', 'Usage'), scope: 'current' },
      { key: 'providers', title: text('providers', 'Model providers'), scope: 'all' },
      { key: 'api', title: text('api', 'Accounts and API keys'), scope: 'all' },
      { key: 'plugins', title: text('plugins', 'Agent Plugins / MCP'), scope: 'all' },
      { key: 'connectivity', title: text('connectivity', 'Connectivity'), scope: 'all' },
      { key: 'storage', title: text('storage', 'Storage and recovery'), scope: 'all' },
      // REQ-PAP-375 / DET-PAP-373 (issue #1461): the Papyrus Vault, for all identities.
      { key: 'vault', title: text('vault', 'Vault'), scope: 'all' },
      // REQ-PAP-415 / DET-PAP-422 (issue #1697): the Papyrus Store, for the current identity.
      { key: 'store', title: text('store', 'Store'), scope: 'current' },
      { key: 'tools', title: text('tools', 'Tools'), scope: 'all' },
      // REQ-PAP-364 / DET-PAP-358 (issue #1092): only where listening is admitted.
      ...(model.ambientAdmitted ? [{ key: 'ambient', title: text('ambient', 'Ambient listening'), scope: 'all' }] : []),
      { key: 'appearance', title: text('appearance', 'Appearance'), scope: 'all' },
      { key: 'language', title: text('language', 'Language'), scope: 'all' },
      { key: 'introduction', title: text('introduction', 'Introduction'), scope: 'all' },
      // REQ-PAP-280 / DET-PAP-275 (issue #1395): what Papyrus is built on.
      { key: 'licenses', title: text('licenses', 'Open-source licenses'), scope: 'all' },
    ];
    const scopeLabels = { current: text('scopeCurrent', 'Current identity'), all: text('scopeAll', 'All identities') };
    const page = model.page || 'api';
    const selectedPage = pages.find(entry => entry.key === page);
    if (!selectedPage) throw new TypeError('Unknown Settings destination');
    const navigation = ui.Signal.node('div', { document: ui.document, className: 'dialog-stack', content: ['current', 'all'].map(scope => ui.recordSection(
      scopeLabels[scope], pages.filter(entry => entry.scope === scope).map(({ key, title }) => ({
        id: 'settings-' + key, title, interactive: true, selected: key === page,
        attributes: { id: 'settings-nav-' + key, 'data-dialog-action': 'navigate', 'data-settings-page': key },
      })), null, { appearance: 'flush', attributes: { 'data-settings-scope-section': scope } },
    )) });
    function settingsModelPicker(actionName, idPrefix, fn, listing, choice, extra) {
      const opts = extra || {};
      let picker = null;
      const dispatch = function (action, payload) {
        const host = picker && picker.element.closest && picker.element.closest('dialog, #settings-dialog, [data-dialog-catalogue-version]');
        const actions = (host && host.__papyrusDialogActions) || options.actions || {};
        const handler = actions[action];
        if (typeof handler !== 'function') return undefined;
        try {
          const result = handler({
            action,
            dialog: host || null,
            model: (host && host.__papyrusDialogModel) || model,
            control: picker.element,
            dataset: { ...(picker.element.dataset || {}) },
            ...payload,
          });
          if (result && typeof result.then === 'function' && root.PapyrusDialogControllers?.reportFailure) {
            return result.catch(error => root.PapyrusDialogControllers.reportFailure(
              (host && host.closest && host.closest('dialog')) || host || null,
              options,
              error,
            ));
          }
          return result;
        } catch (error) {
          if (root.PapyrusDialogControllers?.reportFailure) {
            return root.PapyrusDialogControllers.reportFailure(
              (host && host.closest && host.closest('dialog')) || host || null,
              options,
              error,
            );
          }
          throw error;
        }
      };
      picker = ui.Signal.modelPicker({
        document: ui.document,
        function: fn,
        listing: listing || { function: fn, catalogue_loading: false, providers: [] },
        choice: choice || null,
        layout: 'settings',
        idPrefix,
        disabled: Boolean(opts.disabled),
        allowNone: Boolean(opts.allowNone),
        labels: model.modelPickerLabels || copy.modelPicker || {},
        attributes: {
          'data-dialog-action': actionName,
          'data-dialog-event': 'model-picker',
          ...(opts.attributes || {}),
        },
      }, {
        choose: nextChoice => dispatch(actionName, { choice: nextChoice, value: nextChoice }),
        fix: row => dispatch('fix-model-choice', { row, value: row }),
      });
      return picker.element;
    }
    // Issue #1143: one page anatomy. A page opens with its scope and one lead
    // sentence; settings follow in frameless titled groups of rows and fields.
    // A row's switch carries the row title as its accessible name only.
    const lead = (value) => value ? ui.Signal.node('p', { document: ui.document, text: value, attributes: { 'data-settings-lead': '' } }) : null;
    const group = (title, supporting, content, actions, attributes) => ui.card({ title, supporting, overflow: 'visible',
      content: (Array.isArray(content) ? content : [content]).filter(Boolean), actions: actions || [], attributes: { 'data-settings-group': '', ...(attributes || {}) } });
    const rows = (items, empty) => ui.records(items.filter(Boolean), empty || null, { embedded: true });
    const switchRow = (id, title, detail, checked, disabled, attributes, extra) => ({ id, title, detail, setting: true, ...(extra || {}),
      control: ui.Signal.switchControl({ document: ui.document, label: title, labelClassName: 'caption visually-hidden', checked: Boolean(checked), disabled: Boolean(disabled), attributes }) });
    let detail;
    let pageLead = null;
    let pageFeedback = null;
    let pageBack = null;
    const vaultErrorMessage = (code, fallback) => ({
      vault_not_open: text('vaultNotOpen', 'The Vault is not open for you yet.'),
      vault_missing: text('vaultMissing', 'Turn on the Vault in Settings → Vault first.'),
      not_connected: text('vaultUnauthorized', 'Your Papyrus Vault connection is no longer authorized. Open Settings → Vault to reconnect.'),
      unauthorized: text('vaultUnauthorized', 'Your Papyrus Vault connection is no longer authorized. Open Settings → Vault to reconnect.'),
      vault_kept_elsewhere: text('vaultKeptElsewhere', 'This Vault is now kept by another computer.'),
      vault_full: text('vaultFull', 'Your Vault is full. Your last backup is still safe.'),
      no_vault: text('vaultNoVault', 'This code does not open a Vault.'),
      unreadable: text('vaultUnreadable', 'This backup could not be read safely.'),
      mistyped: text('vaultMistyped', 'This recovery code is mistyped. Check it and try again.'),
      running: text('vaultRunning', 'A backup is already running.'),
      pairing_not_found: text('vaultPairingNotFound', 'No active pairing request matches this code.'),
      pairing_expired: text('vaultPairingExpired', 'This pairing code expired. Generate a new code in Papyrus Web and try again.'),
      pairing_timeout: text('vaultPairingTimeout', 'The other device did not respond to the verification handshake in time. Try again.'),
      network: text('vaultNetwork', 'The Vault could not be reached. Papyrus tries again by itself.'),
    })[code] || fallback || text('vaultFailed', 'The Vault could not finish this. Papyrus tries again by itself.');
    if (page === 'connectivity' && model.capabilities && model.capabilities.web_host) {
      const webVault = model.vault || {};
      const linked = Boolean(webVault.linked);
      const temporary = Boolean(webVault.temporary);
      const busy = Boolean(model.busy || webVault.busy);
      const devices = Array.isArray(webVault.devices) ? webVault.devices : [];
      const whenShort = (ms) => ms ? new Date(ms).toLocaleString(model.locale || undefined, { dateStyle: 'medium', timeStyle: 'short' }) : '';
      if (webVault.error) pageFeedback = { text: vaultErrorMessage(webVault.error.error, webVault.error.message), kind: 'error' };
      if (!linked) {
        pageLead = 'Connect or create a Vault to sync your library and connect other devices like PapyrusMobile.';
        detail = [
          ui.notice({
            id: 'settings-connectivity-vault-required',
            title: 'Connect to a Vault first',
            detail: 'Your browser is currently in local-only mode. Connect to a Vault in Settings → Vault before pairing PapyrusMobile or another browser.',
            status: { text: temporary ? 'Temporary session' : 'Local only', variant: temporary ? 'caution' : 'outline' },
            actions: [
              ui.Signal.button({
                document: ui.document,
                text: 'Open Vault settings',
                variant: 'primary',
                attributes: { id: 'settings-connectivity-open-vault', 'data-dialog-action': 'navigate', 'data-settings-page': 'vault' },
              }),
            ],
          }),
        ];
      } else if (temporary) {
        pageLead = 'Approve another device — such as PapyrusMobile, another browser, or Papyrus Desktop — to join your encrypted Vault.';
        detail = [
          ui.notice({
            id: 'settings-connectivity-temporary-guard',
            title: 'Temporary sessions cannot manage devices',
            detail: 'This temporary memory-only browser session can sync with your Vault while open, but only remembered browsers or Desktop can approve new devices or revoke access.',
            status: { text: 'Temporary', variant: 'caution' },
            actions: [
              ui.Signal.button({
                document: ui.document,
                text: 'Open Vault settings',
                variant: 'secondary',
                attributes: { id: 'settings-connectivity-open-vault', 'data-dialog-action': 'navigate', 'data-settings-page': 'vault' },
              }),
            ],
          }),
        ];
      } else {
        pageLead = 'Approve another device — such as PapyrusMobile, another browser, or Papyrus Desktop — to join your encrypted Vault.';
        const approveField = ui.Signal.field({
          document: ui.document,
          label: 'Pairing code',
          value: webVault.approveInput || '',
          placeholder: 'ABCD-EFGH',
          disabled: busy,
          attributes: { id: 'settings-vault-approve-input', autocomplete: 'off', spellcheck: 'false', 'data-dialog-action': 'vault-web-approve-input' },
        });
        const approveStatusNode = webVault.approve_status
          ? ui.Signal.node('p', { document: ui.document, text: webVault.approve_status, attributes: { id: 'settings-vault-approve-status', role: 'status' } })
          : null;
        const pendingWebSas = webVault.pending_sas_approval || null;
        const webSasNode = pendingWebSas && pendingWebSas.sasCode
          ? ui.Signal.node('code', { document: ui.document, text: pendingWebSas.sasCode, attributes: { id: 'settings-vault-web-sas-code', 'data-vault-sas-code': '' } })
          : null;
        const approveTrailing = pendingWebSas
          ? [
              ui.action('vault-web-cancel-sas', 'Cancel', 'secondary', busy, { id: 'settings-vault-web-cancel-sas-btn' }),
              ui.action('vault-web-confirm-sas', 'Confirm codes match', 'primary', busy, { id: 'settings-vault-web-confirm-sas-btn', 'data-pair-id': pendingWebSas.pairId || '' }),
            ]
          : [
              webVault.qr_scan_supported ? ui.action('vault-web-scan-qr', 'Scan QR code', 'secondary', busy, { id: 'settings-vault-scan-qr' }) : null,
              ui.action('vault-web-approve-code', 'Approve device', 'primary', busy, { id: 'settings-vault-approve-btn' }),
            ].filter(Boolean);
        const pairOtherGroup = group('Connect another device', null, rows([{
          id: 'settings-vault-approve-row',
          title: 'Approve with pairing code',
          detail: 'Open Settings → Vault on another browser or device, generate an 8-character pairing code, and enter it here.',
          setting: true,
          composite: true,
          content: [pendingWebSas ? webSasNode : approveField, approveStatusNode].filter(Boolean),
          trailing: approveTrailing,
        }]));
        const devicesGroup = group('Connected devices', null, rows(devices.map((device) => ({
          id: 'settings-vault-device-' + device.id,
          title: device.label || 'Connected device',
          detail: device.created_ms ? 'Connected ' + whenShort(device.created_ms) : undefined,
          setting: true,
          composite: true,
          status: device.current ? { text: 'This browser', variant: 'success' } : { text: 'Active', variant: 'outline' },
          trailing: device.current ? [] : [
            ui.action('vault-web-revoke-device', 'Revoke', 'danger-secondary', busy, {
              id: 'settings-vault-revoke-' + device.id,
              'data-device-id': device.id,
            }),
          ],
        })), { title: 'No other connected devices yet', supporting: 'Devices paired to this Vault appear here and sync automatically.' }));
        detail = [pairOtherGroup, devicesGroup];
      }
    } else if (page === 'connectivity') {
      const pairing = model.pairing;
      const qr = pairing ? ui.Signal.node('img', { document: ui.document, attributes: {
        src: 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(pairing.svg),
        alt: text('qrAlt', 'Scan this QR code with PapyrusMobile'), width: '280', height: '280',
        style: 'max-width:100%;height:auto', 'data-companion-qr': '',
      } }) : null;
      pageLead = text('pairHelp', 'Open PapyrusMobile and scan this code. A paired phone can read your library, save what you enter in documents, and read and continue their conversations.');
      const pairingGroup = group(text('pairTitle', 'Connect an iPhone'), null,
        pairing ? [qr, ui.facts([
          [text('access', 'Access'), model.pairAccessLabel || text('pairAccess', 'A paired phone can read your library, save what you enter in documents, and read and continue their conversations.')],
          [text('expires', 'Expires'), model.expiresLabel || String(pairing.expires_at)],
        ], { density: 'compact' })] : null,
        [pairing ? ui.action('cancel-pairing', text('cancelPairing', 'Cancel pairing'), 'secondary', model.busy) : ui.action('pair', text('showQr', 'Show pairing QR code'), 'primary', model.busy)]);
      const devices = group(text('devices', 'Paired iPhones'), null, rows((model.devices || []).map(device => ({
        id: device.fingerprint, title: device.name, setting: true,
        content: ui.facts([
          [text('access', 'Access'), device.accessLabel || text('deviceAccess', 'Reads your library, saves entries, and continues conversations')],
          [text('fingerprint', 'Device fingerprint'), ui.Signal.fingerprint({ document: ui.document, value: device.fingerprint, label: text('fingerprint', 'Device fingerprint'), tooltip: device.fingerprint })],
          [text('pairedAt', 'Paired'), device.pairedLabel || String(device.paired_at)],
          [text('lastUsed', 'Last used'), device.lastUsedLabel || String(device.last_used)],
        ], { density: 'compact' }),
        trailing: ui.action('disconnect', text('disconnect', 'Disconnect'), 'danger-secondary', model.busy, { id: 'settings-disconnect-' + device.fingerprint, 'data-device-fingerprint': device.fingerprint }),
      })), { title: text('noDevices', 'No paired iPhones'), supporting: text('noDevicesHelp', 'Only a fresh QR scan can authorize a new device.') }));
      const trustGroup = group(text('trustTitle', 'Your computer remains in control'), text('trustHelp', 'Each iPhone has its own device identity. Disconnect immediately revokes its access without affecting other phones. iroh encrypts the connection; direct local connections work without internet. Public iroh relay services may assist connectivity when internet is available.'));
      const connectivityGroups = [pairingGroup, devices, trustGroup];
      const vault = model.vault || {};
      const vaultBusy = Boolean(model.busy || vault.busy);
      const whenShort = (ms) => ms ? new Date(ms).toLocaleString(model.locale || undefined, { dateStyle: 'medium', timeStyle: 'short' }) : '';
      if (vault.error) pageFeedback = { text: vaultErrorMessage(vault.error.error, vault.error.message), kind: 'error' };
      if (vault.state === 'on' && vault.web_pairing) {
        const approveField = ui.Signal.field({
          document: ui.document,
          label: 'Pairing code',
          value: vault.desktopApproveInput || '',
          placeholder: 'XXXX-XXXX',
          disabled: vaultBusy,
          attributes: { id: 'settings-vault-desktop-approve-input', autocomplete: 'off', spellcheck: 'false', 'data-dialog-action': 'vault-desktop-approve-input' },
        });
        const approveStatus = vault.desktopApproveStatus
          ? ui.Signal.node('p', { document: ui.document, text: vault.desktopApproveStatus, attributes: { id: 'settings-vault-desktop-approve-status', role: 'status' } })
          : null;
        const desktopPendingSas = vault.desktopPendingSas || null;
        const desktopSasNode = desktopPendingSas && desktopPendingSas.sasCode
          ? ui.Signal.node('code', { document: ui.document, text: desktopPendingSas.sasCode, attributes: { id: 'settings-vault-desktop-sas-code', 'data-vault-desktop-sas-code': '' } })
          : null;
        connectivityGroups.push(group('Web app and other devices', null, rows([
          {
            id: 'settings-vault-open-browser-row',
            title: 'Papyrus Web',
            detail: 'Opens Papyrus Web in your default browser. Pair it using the 8-character pairing code or QR commitment below.',
            setting: true,
            composite: true,
            trailing: [ui.action('vault-open-browser', 'Open Papyrus Web', 'primary', vaultBusy, { id: 'settings-vault-open-browser' })],
          },
          {
            id: 'settings-vault-desktop-approve-row',
            title: 'Connect another browser or companion device',
            detail: 'Enter the 8-character pairing code shown on the other device.',
            setting: true,
            composite: true,
            content: [desktopPendingSas ? desktopSasNode : approveField, approveStatus].filter(Boolean),
            trailing: desktopPendingSas
              ? [
                  ui.action('vault-desktop-cancel-sas', 'Cancel', 'secondary', vaultBusy, { id: 'settings-vault-desktop-cancel-sas-btn' }),
                  ui.action('vault-desktop-confirm-sas', 'Confirm codes match', 'primary', vaultBusy, { id: 'settings-vault-desktop-confirm-sas-btn', 'data-pair-id': desktopPendingSas.pairId || '' }),
                ]
              : [ui.action('vault-desktop-approve', 'Approve', 'secondary', vaultBusy, { id: 'settings-vault-desktop-approve-btn' })],
          },
        ])));
        const devs = Array.isArray(vault.devices) ? vault.devices : [];
        connectivityGroups.push(group('Connected devices', null, rows(devs.map((dev) => ({
          composite: true,
          setting: true,
          id: 'settings-vault-device-' + dev.id,
          title: dev.label || 'Connected device',
          detail: dev.created_ms ? 'Connected ' + whenShort(dev.created_ms) : '',
          status: dev.current ? { text: 'This computer', variant: 'success' } : { text: 'Active', variant: 'outline' },
          trailing: dev.current ? [] : [ui.action('vault-desktop-revoke-device', 'Revoke', 'danger-secondary', vaultBusy, { 'data-device-id': dev.id })],
        })), { title: 'No other connected devices', supporting: 'Open Papyrus Web or approve a pairing code above to connect a browser or companion device.' })));
      } else if (vault.state && vault.state !== 'loading' && vault.state !== 'on') {
        connectivityGroups.push(group('Web app and other devices', null, ui.notice({
          id: 'settings-connectivity-desktop-vault-required',
          title: 'Turn on Vault to connect browsers and other devices',
          detail: 'Enable Papyrus Vault in Settings → Vault to connect Papyrus Web and manage Vault devices.',
          status: { text: 'Vault required', variant: 'outline' },
          actions: [
            ui.Signal.button({
              document: ui.document,
              text: 'Open Vault settings',
              variant: 'primary',
              attributes: { id: 'settings-connectivity-open-vault', 'data-dialog-action': 'navigate', 'data-settings-page': 'vault' },
            }),
          ],
        })));
      }
      detail = connectivityGroups;
    } else if (page === 'api') {
      // Issue #1143: every provider credential in place, no second dialog.
      const keys = model.providerKeys || { providers: [], copy: {} };
      const keyCopy = keys.copy || {};
      const providers = keys.providers || [];
      pageLead = providers.length && providers.every(provider => provider.mutable === false)
        ? (keyCopy.readOnlyCaption || 'Read-only credentials supplied by the test environment.')
        : text('apiHelp', 'Add, change or remove AI-provider credentials. Stored values are never shown.');
      detail = group(keyCopy.providers || text('apiProviders', 'Providers'), null, rows(providers.map(provider => {
        const key = provider.providerKey, mutable = provider.mutable !== false, editing = mutable && Boolean(provider.editing), configured = Boolean(provider.configured);
        const hasApiKey = provider.hasApiKey !== undefined ? Boolean(provider.hasApiKey) : configured;
        const oauth = key === 'openai' ? (provider.chatgptOAuth || null) : null;
        const anthropic = key === 'anthropic';
        const boundary = keyCopy.anthropicBoundary || 'Use an Anthropic API key scoped to Default or another single workspace. All-workspaces keys require a workspace ID and are not supported here.';
        const act = (name, label, variant, disabled) => ui.action('key-' + name, label, variant, disabled, { 'data-provider-key': key });
        const keyField = !editing ? null : ui.field(keyCopy.apiKey || 'API key', '', hasApiKey ? (keyCopy.optionalReplacement || 'Leave empty to keep the saved key.') : (keyCopy.entryHint || 'The value remains readable while you enter it and is cleared after saving.'),
          { type: 'text', autocomplete: 'off', attributes: { 'data-provider-key': key, 'data-provider-key-input': '', spellcheck: 'false' } });
        const contentItems = [];
        const actions = [];
        if (oauth) {
          const oauthState = oauth.state || 'disconnected';
          if (oauthState === 'pending') {
            const label = oauth.pending_phase || keyCopy.chatGptWaiting || 'Waiting for browser sign-in';
            contentItems.push(ui.Signal.progress({
              document: ui.document,
              label,
              attributes: { id: 'settings-openai-oauth-progress', 'data-openai-oauth-progress': '', 'aria-label': label },
            }));
            actions.push(ui.action('openai-oauth-cancel', keyCopy.chatGptCancel || 'Cancel', 'secondary', false, { id: 'settings-openai-oauth-cancel' }));
          } else if (oauthState === 'connected') {
            const acctText = oauth.account_label
              ? (keyCopy.chatGptConnected || 'Signed in with ChatGPT') + ' · ' + oauth.account_label
              : (keyCopy.chatGptConnected || 'Signed in with ChatGPT');
            contentItems.push(ui.Signal.node('p', {
              document: ui.document,
              text: acctText,
              attributes: { id: 'settings-openai-oauth-connected', 'data-openai-oauth-state': 'connected' },
            }));
            if (hasApiKey) {
              const modeVal = provider.authMode === 'chatgpt_oauth' ? 'chatgpt_oauth' : 'api_key';
              const modeField = ui.field(
                keyCopy.activeMethod || 'Active method',
                modeVal,
                keyCopy.noSilentFallback || 'Papyrus uses only the selected method and never silently falls back to paid API spend.',
                {
                  tagName: 'select',
                  attributes: {
                    id: 'settings-openai-auth-mode',
                    'data-dialog-action': 'set-openai-auth-mode',
                  },
                  content: [
                    ui.Signal.node('option', {
                      document: ui.document,
                      text: keyCopy.methodChatGpt || 'ChatGPT account',
                      attributes: modeVal === 'chatgpt_oauth' ? { value: 'chatgpt_oauth', selected: 'selected' } : { value: 'chatgpt_oauth' },
                    }),
                    ui.Signal.node('option', {
                      document: ui.document,
                      text: keyCopy.methodApiKey || 'API key',
                      attributes: modeVal === 'api_key' ? { value: 'api_key', selected: 'selected' } : { value: 'api_key' },
                    }),
                  ],
                },
              );
              const modeSelect = modeField.querySelector('select');
              modeSelect.value = modeVal;
              if (root.PapyrusSelect?.enhanceSelect) {
                root.PapyrusSelect.enhanceSelect(modeSelect, { document: ui.document, Signal: ui.Signal, underline: true, emphasis: 'regular' });
                const modeTrigger = modeField.querySelector('.cselect-trigger');
                if (modeTrigger) {
                  modeTrigger.id = 'settings-openai-auth-mode-trigger';
                  modeTrigger.setAttribute('aria-label', keyCopy.activeMethod || 'Active method');
                  const modeLabel = modeField.querySelector('label');
                  if (modeLabel) modeLabel.setAttribute('for', modeTrigger.id);
                }
              }
              contentItems.push(modeField);
            }
            actions.push(ui.action('openai-oauth-disconnect', keyCopy.chatGptDisconnect || 'Disconnect ChatGPT', 'danger-secondary', false, { id: 'settings-openai-oauth-disconnect' }));
          } else {
            contentItems.push(ui.Signal.node('p', {
              document: ui.document,
              text: keyCopy.chatGptDisclosure || 'Document requests go to OpenAI under your ChatGPT plan. Papyrus cannot read your ChatGPT chat history.',
              attributes: { id: 'settings-openai-oauth-disclosure', 'data-openai-oauth-state': oauthState },
            }));
            if (oauth.last_error) {
              contentItems.push(ui.Signal.node('p', {
                document: ui.document,
                text: oauth.last_error,
                attributes: { id: 'settings-openai-oauth-error', role: 'status' },
              }));
            }
            actions.push(ui.action('openai-oauth-start', keyCopy.signInWithChatGpt || 'Sign in with ChatGPT', configured ? 'secondary' : 'primary', false, { id: 'settings-openai-oauth-start' }));
          }
        }
        if (keyField) contentItems.push(keyField);
        if (mutable) {
          if (editing) {
            actions.push(act('discard', keyCopy.discard || 'Discard change'), act(hasApiKey ? 'save' : 'add', hasApiKey ? (keyCopy.save || 'Save') : (keyCopy.add || 'Add credential'), 'primary'));
          } else if (hasApiKey) {
            actions.push(act('edit', keyCopy.change || 'Change'), act('remove', keyCopy.remove || 'Remove', 'danger-secondary', !provider.removable));
          } else {
            actions.push(act('edit', keyCopy.add || 'Add credential'));
          }
        }
        const detailText = !mutable ? (provider.readOnlyDetail || 'Read-only credential supplied by the test environment.') + (anthropic ? ' ' + boundary : '')
          : hasApiKey && !editing ? (keyCopy.savedValueBoundary || 'Stored securely in ' + (provider.source || 'Keychain') + '. Papyrus never shows the saved value.') + (anthropic ? ' ' + boundary : '')
          : editing ? (anthropic ? boundary : (keyCopy.entryBoundary || 'Enter the value below. It is cleared from this form after saving.'))
          : oauth && oauth.state === 'connected' ? (keyCopy.chatGptConnected || 'Signed in with ChatGPT')
          : anthropic ? boundary : (keyCopy.noKey || 'No key saved yet.');
        return ui.credentialRecord({
          id: 'settings-credential-' + key,
          title: provider.label,
          credentialLabel: keyCopy.credentialName || 'Credential name',
          credentialName: provider.credential,
          detail: detailText,
          status: { text: configured ? (keyCopy.configured || 'Configured') : (keyCopy.needsKey || 'Needs key'), variant: configured ? 'success' : 'caution' },
          field: contentItems.length === 0 ? null : contentItems.length === 1 ? contentItems[0] : contentItems,
          actions,
          attributes: { 'data-dialog-record': 'provider-credential', 'data-provider-key': key },
        });
      }), { title: keyCopy.empty || 'No providers', supporting: keyCopy.emptySupporting || 'No AI provider credentials are available.' }));
    } else if (page === 'shared-ai') {
      const kl = model.keyLeases || {};
      const klCopy = kl.copy || {};
      const klText = (k, fallback) => klCopy[k] || text(k, fallback);
      pageLead = klText('keyLeasePageLead', 'Share AI access with connected peers for this identity without exposing your raw API key.');
      if (!model.keyLeases) {
        detail = ui.Signal.node('p', { document: ui.document, text: text('toolsLoading', 'Loading settings…'), attributes: { role: 'status' } });
      } else {
        const busy = Boolean(kl.busy);
        const lent = Array.isArray(kl.lent) ? kl.lent : [];
        const perBorrowerTotals = Array.isArray(kl.perBorrowerTotals) ? kl.perBorrowerTotals : [];
        const borrowed = Array.isArray(kl.borrowed) ? kl.borrowed : [];
        const pendingBorrowed = Array.isArray(kl.pendingBorrowed) ? kl.pendingBorrowed : [];
        const form = kl.form || {};
        const peers = Array.isArray(kl.eligiblePeers) ? kl.eligiblePeers : [];
        const rawProviders = Array.isArray(kl.eligibleProviders) ? kl.eligibleProviders : [];
        const normalizedProviders = rawProviders.map(p => ({
          id: p.id || p.provider,
          label: p.label || p.provider || p.id,
          defaultRegion: p.defaultRegion ?? p.default_region ?? 'global',
          defaultInferenceGeo: p.defaultInferenceGeo ?? p.default_inference_geo ?? null,
          endpointOptions: Array.isArray(p.endpointOptions) ? p.endpointOptions : (Array.isArray(p.endpoint_options) ? p.endpoint_options : []),
        })).filter(p => p.id);
        const lendableProviders = normalizedProviders.length
          ? normalizedProviders
          : [{ id: 'openai-compatible', label: 'Custom OpenAI-compatible' }];
        const storeErrorText = typeof kl.storeError === 'string'
          ? kl.storeError
          : (kl.storeError && (kl.storeError.message || kl.storeError.code)) ? String(kl.storeError.message || kl.storeError.code) : '';
        const statusMeta = (status) => status === 'active'
          ? { text: klText('keyLeaseStatusActive', 'Active'), variant: 'success' }
          : status === 'revoked'
            ? { text: klText('keyLeaseStatusRevoked', 'Revoked'), variant: 'caution' }
            : status === 'exhausted'
              ? { text: klText('keyLeaseStatusExhausted', 'Exhausted'), variant: 'outline' }
              : { text: klText('keyLeaseStatusExpired', 'Expired'), variant: 'outline' };
        const enhanceControlSelect = (fieldWrap, selectId, ariaLabel) => {
          const sel = fieldWrap.querySelector('select');
          if (!sel || !root.PapyrusSelect?.enhanceSelect) return;
          root.PapyrusSelect.enhanceSelect(sel, { document: ui.document, Signal: ui.Signal });
          const trigger = fieldWrap.querySelector('.cselect-trigger');
          if (trigger) {
            trigger.id = selectId + '-trigger';
            trigger.setAttribute('aria-label', ariaLabel);
            const labelEl = fieldWrap.querySelector('label');
            if (labelEl) labelEl.setAttribute('for', trigger.id);
          }
        };
        const lentContent = [];
        if (kl.busy) {
          lentContent.push(ui.Signal.progress({
            document: ui.document,
            label: kl.busy,
            attributes: { id: 'settings-key-lease-progress', 'data-key-lease-progress': '', 'aria-label': kl.busy },
          }));
        }
        if (storeErrorText && !kl.storeConnected) {
          lentContent.push(ui.notice({
            id: 'settings-key-lease-store-notice',
            title: klText('keyLeaseStoreRequiredTitle', 'Connect to the Papyrus Store first'),
            detail: storeErrorText,
            status: { text: klText('keyLeaseStoreRequiredStatus', 'Disconnected'), variant: 'caution' },
          }));
        }
        if (kl.createdGrant) {
          const deliveredViaP2p = kl.createdDeliveryStatus === 'delivered_p2p';
          const queuedViaP2p = kl.createdDeliveryStatus === 'queued_p2p';
          const grantField = kl.showCreatedToken
            ? ui.field(klText('keyLeaseGrantLabel', 'Sealed offline grant token'), kl.createdGrant,
                klText('keyLeaseGrantHelp', 'Delivered automatically over your peer connection, or send this sealed offline token (pklease2…).'),
                { tagName: 'textarea', rows: 3, readOnly: true, attributes: { id: 'settings-key-lease-created-token', readonly: 'readonly', 'data-key-lease-created-token': '' } })
            : null;
          lentContent.push(ui.notice({
            id: 'settings-key-lease-created-grant',
            title: klText('keyLeaseCreatedTitle', 'Lent key ready'),
            detail: deliveredViaP2p
              ? klText('keyLeaseCreatedDeliveredDetail', 'Delivered over your direct peer connection using 2-of-2 split-key wrapping. Prompts go directly from your peer to the AI provider.')
              : queuedViaP2p
                ? klText('keyLeaseCreatedQueuedDetail', 'Waiting for your peer to come online — Papyrus will deliver it automatically when they reconnect. Papyrus Store holds only the random 32-byte cloud share.')
                : klText('keyLeaseCreatedDetail', 'Sealed offline grant ready. Papyrus Store holds only the random 32-byte cloud share and never sees your raw API key or prompts.'),
            status: {
              text: deliveredViaP2p
                ? klText('keyLeaseDeliveredP2pTag', 'Delivered over peer connection')
                : queuedViaP2p
                  ? klText('keyLeaseQueuedP2pTag', 'Waiting for peer to come online')
                  : klText('keyLeaseStatusActive', 'Active'),
              variant: deliveredViaP2p ? 'success' : 'info',
            },
            content: grantField ? [grantField] : [],
            actions: [
              ui.action('key-lease-copy-grant', klText('keyLeaseCopyGrant', 'Copy offline token'), 'secondary', false, { id: 'settings-key-lease-copy-btn' }),
              ui.action('key-lease-toggle-created-token', kl.showCreatedToken ? klText('keyLeaseHideOfflineToken', 'Hide token') : klText('keyLeaseShowOfflineToken', 'Show token'), 'quiet', false, { id: 'settings-key-lease-toggle-token-btn' }),
              ui.action('key-lease-dismiss-grant', klText('keyLeaseDone', 'Done'), 'primary', false, { id: 'settings-key-lease-dismiss-grant-btn' }),
            ],
          }));
        }
        if (kl.formOpen) {
          const formNodes = [];
          formNodes.push(ui.notice({
            id: 'settings-key-lease-custody-notice',
            title: klText('keyLeaseCustodyTitle', 'Direct connection & split-key custody'),
            detail: klText('keyLeaseCustodyDetail', 'Prompts travel directly from your peer’s computer to the AI provider — never through Papyrus servers. Your API key is split cryptographically into a peer share (unusable alone) and a random 32-byte cloud share held in EU Store. Revoking blocks future turns immediately while any running turn finishes; if trust is broken, rotate your key at the provider.'),
            status: { text: klText('keyLeaseCustodyBadge', 'Zero prompt proxy'), variant: 'info' },
          }));
          const selectedPeer = form.borrower_fingerprint || (peers[0]?.fingerprint || '');
          const peerLabel = klText('keyLeasePeerLabel', 'Peer');
          const peerField = ui.field(peerLabel, selectedPeer,
            peers.length ? klText('keyLeasePeerHelp', 'Only verified peers in People can receive a lent key.') : klText('keyLeaseNoPeers', 'Connect with a peer in People first.'),
            {
              tagName: 'select',
              disabled: busy || !peers.length,
              attributes: { id: 'settings-key-lease-peer', 'data-key-lease-field': 'borrower_fingerprint', 'data-dialog-action': 'key-lease-form-field' },
              content: (peers.length ? peers : [{ fingerprint: '', name: klText('keyLeaseNoPeersOption', 'No connected peers') }]).map(p =>
                ui.Signal.node('option', {
                  document: ui.document,
                  text: p.name || p.fingerprint,
                  attributes: p.fingerprint === selectedPeer ? { value: p.fingerprint, selected: 'selected' } : { value: p.fingerprint },
                })),
            });
          if (peerField.querySelector('select')) peerField.querySelector('select').value = selectedPeer;
          enhanceControlSelect(peerField, 'settings-key-lease-peer', peerLabel);
          formNodes.push(peerField);

          const selectedProv = form.provider || (lendableProviders[0]?.id || 'openai');
          const provLabel = klText('keyLeaseProviderLabel', 'AI provider');
          const provField = ui.field(provLabel, selectedProv,
            klText('keyLeaseProviderHelp', 'Built-in providers use your saved credential for that provider.'),
            {
              tagName: 'select',
              disabled: busy,
              attributes: { id: 'settings-key-lease-provider', 'data-key-lease-field': 'provider', 'data-dialog-action': 'key-lease-form-field' },
              content: lendableProviders.map(p =>
                ui.Signal.node('option', {
                  document: ui.document,
                  text: p.label,
                  attributes: p.id === selectedProv ? { value: p.id, selected: 'selected' } : { value: p.id },
                })),
            });
          if (provField.querySelector('select')) provField.querySelector('select').value = selectedProv;
          enhanceControlSelect(provField, 'settings-key-lease-provider', provLabel);
          formNodes.push(provField);

          const selectedProvObj = lendableProviders.find(p => p.id === selectedProv) || null;
          const regionOptions = Array.isArray(selectedProvObj?.endpointOptions) ? selectedProvObj.endpointOptions : [];
          if (regionOptions.length > 1) {
            const selectedRegion = form.region || selectedProvObj?.defaultRegion || regionOptions[0]?.id || 'global';
            const regionLabel = klText('keyLeaseRegionLabel', 'Endpoint region');
            const regionField = ui.field(regionLabel, selectedRegion,
              klText('keyLeaseRegionHelp', 'Select the official regional endpoint to pin on this lent key.'),
              {
                tagName: 'select',
                disabled: busy,
                attributes: { id: 'settings-key-lease-region', 'data-key-lease-field': 'endpoint_region', 'data-dialog-action': 'key-lease-form-field' },
                content: regionOptions.map(opt =>
                  ui.Signal.node('option', {
                    document: ui.document,
                    text: opt.label,
                    attributes: opt.id === selectedRegion ? { value: opt.id, selected: 'selected' } : { value: opt.id },
                  })),
              });
            if (regionField.querySelector('select')) regionField.querySelector('select').value = selectedRegion;
            enhanceControlSelect(regionField, 'settings-key-lease-region', regionLabel);
            formNodes.push(regionField);
          }

          formNodes.push(ui.field(
            klText('keyLeaseModelsLabel', 'Allowed models'),
            form.allowed_models || '',
            klText('keyLeaseModelsHelp', 'Comma-separated model IDs your peer may call (for example: gpt-5.4, gpt-5.4-mini).'),
            { type: 'text', disabled: busy, attributes: { id: 'settings-key-lease-models', autocomplete: 'off', spellcheck: 'false', 'data-key-lease-field': 'allowed_models', 'data-dialog-action': 'key-lease-form-input' } },
          ));

          if (selectedProv === 'openai-compatible' || Boolean(form.isCustomEndpoint)) {
            formNodes.push(ui.field(
              klText('keyLeaseEndpointLabel', 'Endpoint URL'),
              form.endpoint || '',
              klText('keyLeaseEndpointHelp', 'Enter the custom HTTPS destination URL. Changing the host requires explicit confirmation.'),
              { type: 'url', disabled: busy, attributes: { id: 'settings-key-lease-endpoint', autocomplete: 'off', spellcheck: 'false', 'data-key-lease-field': 'endpoint', 'data-dialog-action': 'key-lease-endpoint-input' } },
            ));
          }

          if (form.isCustomEndpoint) {
            formNodes.push(rows([
              switchRow(
                'settings-key-lease-custom-confirm-row',
                klText('keyLeaseCustomConfirmTitle', 'Confirm custom destination endpoint'),
                klText('keyLeaseCustomConfirmDetail', 'Verify that borrower prompts will go directly from their computer to {host}.').replace('{host}', form.endpointHost || form.endpoint || ''),
                Boolean(form.custom_endpoint_confirmed),
                busy,
                { id: 'settings-key-lease-custom-confirm', 'data-key-lease-field': 'custom_endpoint_confirmed', 'data-dialog-action': 'key-lease-form-field' },
              ),
            ]));
            formNodes.push(ui.field(
              klText('keyLeaseCustomApiKeyLabel', 'Custom endpoint API key (optional)'),
              form.api_key || '',
              klText('keyLeaseCustomApiKeyHelp', 'Only needed for custom openai-compatible endpoints without a saved Keychain key. Never shown again.'),
              { type: 'text', disabled: busy, attributes: { id: 'settings-key-lease-custom-api-key', autocomplete: 'off', spellcheck: 'false', 'data-key-lease-field': 'api_key', 'data-dialog-action': 'key-lease-form-input' } },
            ));
          }

          formNodes.push(ui.field(
            klText('keyLeaseTurnsLabel', 'Turn allowance'),
            String(form.max_turns ?? 20),
            klText('keyLeaseTurnsHelp', 'Maximum AI turns allowed on this grant (1–1000). Auto-wipes on the relay when exhausted.'),
            { type: 'number', disabled: busy, attributes: { id: 'settings-key-lease-max-turns', min: '1', max: '1000', step: '1', 'data-key-lease-field': 'max_turns', 'data-dialog-action': 'key-lease-form-input' } },
          ));

          formNodes.push(ui.field(
            klText('keyLeaseExpiryLabel', 'Expiry (days)'),
            String(form.expiry_days ?? 7),
            klText('keyLeaseExpiryHelp', 'Automatic expiry in days (1–90).'),
            { type: 'number', disabled: busy, attributes: { id: 'settings-key-lease-expiry-days', min: '1', max: '90', step: '1', 'data-key-lease-field': 'expiry_days', 'data-dialog-action': 'key-lease-form-input' } },
          ));

          formNodes.push(rows([
            switchRow(
              'settings-key-lease-web-search-row',
              klText('keyLeaseWebSearchLabel', 'Allow web search'),
              klText('keyLeaseWebSearchHelp', 'Off by default. Lets the borrower use web search on supported providers.'),
              Boolean(form.allow_web_search),
              busy,
              { id: 'settings-key-lease-web-search', 'data-key-lease-field': 'allow_web_search', 'data-dialog-action': 'key-lease-form-field' },
            ),
            switchRow(
              'settings-key-lease-file-uploads-row',
              klText('keyLeaseFileUploadsLabel', 'Allow file uploads'),
              klText('keyLeaseFileUploadsHelp', 'Off by default. Lets the borrower attach files with prompts.'),
              Boolean(form.allow_file_uploads),
              busy,
              { id: 'settings-key-lease-file-uploads', 'data-key-lease-field': 'allow_file_uploads', 'data-dialog-action': 'key-lease-form-field' },
            ),
          ]));

          formNodes.push(ui.field(
            klText('keyLeaseLocalNoteLabel', 'Private note (stays on this computer)'),
            form.local_note || '',
            klText('keyLeaseLocalNoteHelp', 'Never sent to the Papyrus Store or to the borrower.'),
            { type: 'text', disabled: busy, attributes: { id: 'settings-key-lease-local-note', autocomplete: 'off', 'data-key-lease-field': 'local_note', 'data-dialog-action': 'key-lease-form-input' } },
          ));

          const createBlocked = busy
            || !peers.length
            || !String(form.allowed_models || '').trim()
            || (Boolean(form.isCustomEndpoint) && !Boolean(form.custom_endpoint_confirmed));
          formNodes.push(ui.Signal.actionGroup({
            document: ui.document,
            actions: [
              ui.action('key-lease-cancel-form', klText('action.cancel', 'Cancel'), 'secondary', busy, { id: 'settings-key-lease-cancel-btn' }),
              ui.action('key-lease-create', klText('keyLeaseCreateAction', 'Lend key'), 'primary', createBlocked, { id: 'settings-key-lease-create-btn' }),
            ],
          }));
          lentContent.push(ui.Signal.dialogBody({
            document: ui.document,
            className: 'dialog-body--sections',
            attributes: { id: 'settings-key-lease-form' },
            content: formNodes,
          }));
        }
        if (perBorrowerTotals.length) {
          lentContent.push(rows(perBorrowerTotals.map(summary => ({
            id: 'settings-key-lease-borrower-total-' + String(summary.borrower_fingerprint || '').slice(0, 12),
            title: summary.borrower_name || String(summary.borrower_fingerprint || '').slice(0, 12),
            detail: `${Number(summary.total_turns || 0)} ${klText('keyLeaseTotalTurnsLabel', 'total turns')} · ${Number(summary.total_tokens || 0)} ${klText('keyLeaseTotalTokensLabel', 'total tokens')}`,
            status: { text: `${summary.active_leases || 0}/${summary.total_leases || 0}`, variant: (summary.active_leases || 0) > 0 ? 'info' : 'outline' },
            listAttributes: { 'data-key-lease-borrower-total': summary.borrower_fingerprint },
          }))));
        }
        const resolveLeaseRegionLabel = (item) => {
          if (item?.endpoint_region) return item.endpoint_region;
          const prov = String(item?.provider || '').toLowerCase();
          const geo = String(item?.inference_geo || '').toLowerCase();
          if (prov === 'anthropic' && geo === 'us') return 'United States';
          const host = String(item?.endpoint_host || '').toLowerCase();
          const provMeta = lendableProviders.find(p => p.id === prov);
          const opt = (provMeta?.endpointOptions || []).find(
            o => o.id !== 'global' && String(o.host || '').toLowerCase() === host,
          );
          if (opt?.label) return opt.label;
          if (host === 'eu.api.openai.com') return 'Europe';
          if (host === 'eu-west-1.api.x.ai') return 'Europe (EU)';
          if (host === 'us.api.openai.com' || host === 'us.api.x.ai') return 'United States';
          if (host === 'au.api.openai.com') return 'Australia';
          if (host === 'in.api.openai.com') return 'India';
          if (host === 'jp.api.openai.com') return 'Japan';
          if (host === 'api.moonshot.cn') return 'China';
          return '';
        };
        const formatLeaseHost = (item) => {
          if (!item) return '';
          if (item.custom_endpoint) return `${klText('keyLeaseCustomHostTag', 'Custom host')}: ${item.endpoint_host}`;
          const region = resolveLeaseRegionLabel(item);
          return region ? `${item.endpoint_host} (${region})` : item.endpoint_host;
        };
        const formatNoticeHost = (item) => {
          if (!item) return '';
          if (item.custom_endpoint) return item.endpoint_host || '';
          const region = resolveLeaseRegionLabel(item);
          return region ? `${item.endpoint_host} (${region})` : item.endpoint_host;
        };
        lentContent.push(rows(lent.map(lease => {
          const active = lease.status === 'active';
          const remaining = Math.max(0, Number(lease.max_turns || 0) - Number(lease.turns_used || 0));
          const deliveryTag = lease.delivery_status === 'delivered_p2p'
            ? klText('keyLeaseDeliveredP2pTag', 'Delivered over peer connection')
            : lease.delivery_status === 'queued_p2p'
              ? klText('keyLeaseQueuedP2pTag', 'Waiting for peer to come online')
              : (lease.delivery_status === 'offline_grant' ? klText('keyLeaseOfflineGrantTag', 'Offline grant ready') : '');
          const detailParts = [
            `${lease.provider} · ${(lease.allowed_models || []).join(', ')}`,
            `${lease.turns_used}/${lease.max_turns} ${klText('keyLeaseTurnsUsedSuffix', 'turns used')} (${remaining} ${klText('keyLeaseRemainingSuffix', 'remaining')})`,
            `${Number(lease.total_tokens || 0)} ${klText('keyLeaseTotalTokensLabel', 'total tokens')}`,
            deliveryTag,
            formatLeaseHost(lease),
            lease.local_note ? `${klText('keyLeaseNotePrefix', 'Note')}: ${lease.local_note}` : '',
          ].filter(Boolean);
          const trailing = [];
          if (active) {
            trailing.push(ui.action('key-lease-top-up', klText('keyLeaseTopUp', '+10 turns'), 'secondary', busy, { 'data-lease-id': lease.lease_id }));
            trailing.push(ui.action('key-lease-revoke', klText('keyLeaseRevoke', 'Revoke'), 'danger-secondary', busy, { 'data-lease-id': lease.lease_id }));
          }
          trailing.push(ui.action('key-lease-delete', klText('action.remove', 'Remove'), 'quiet', busy, { 'data-lease-id': lease.lease_id }));
          return {
            id: 'settings-key-lease-lent-' + lease.lease_id,
            title: lease.borrower_name || lease.borrower_fingerprint.slice(0, 12),
            detail: detailParts.join(' · '),
            status: statusMeta(lease.status),
            trailing: ui.Signal.actionGroup({ document: ui.document, actions: trailing }),
            listAttributes: { 'data-key-lease-lent-row': lease.lease_id, 'data-lease-status': lease.status },
          };
        }), {
          title: klText('keyLeaseLentEmpty', 'No keys lent yet'),
          supporting: klText('keyLeaseLentEmptyHelp', 'Lend an AI provider key to a connected peer with a strict turn allowance and instant revocation.'),
        }));
        const activeLentCount = lent.filter(l => l.status === 'active').length;
        const lentActions = [
          ui.action('key-lease-open-form', klText('keyLeaseOpenForm', 'Lend a key'), 'primary', busy || Boolean(kl.formOpen), { id: 'settings-key-lease-lend-btn' }),
        ];
        if (activeLentCount > 0) {
          lentActions.push(ui.action('key-lease-revoke-all', klText('keyLeaseRevokeAll', 'Revoke all'), 'danger-secondary', busy, { id: 'settings-key-lease-revoke-all-btn' }));
        }
        const lentGroup = group(
          klText('keyLeaseLentTitle', 'Lent to peers'),
          klText('keyLeaseLentSupporting', 'Share AI access with verified peers without exposing your raw API key.'),
          lentContent,
          lentActions,
          { id: 'settings-key-leases-lent' },
        );

        const borrowedContent = [];
        const pendingAckMap = kl.pendingDisclosureAck || {};
        for (const pending of pendingBorrowed) {
          const pRemaining = Math.max(0, Number(pending.max_turns || 0) - Number(pending.turns_used || 0));
          const pCaps = [
            pending.allow_web_search ? klText('keyLeaseCapWeb', 'Web search enabled') : klText('keyLeaseCapNoWeb', 'Web search off'),
            pending.allow_file_uploads ? klText('keyLeaseCapFiles', 'File uploads enabled') : klText('keyLeaseCapNoFiles', 'File uploads off'),
          ].join(' · ');
          const pAck = Boolean(pendingAckMap[pending.lease_id]);
          const pHostLabel = formatNoticeHost(pending);
          borrowedContent.push(ui.notice({
            id: 'settings-key-lease-pending-' + pending.lease_id,
            title: klText('keyLeasePreUseTitle', 'Review direct connection before accepting'),
            detail: klText('keyLeasePreUseDetail', 'Prompts using "{lender}" ({provider}, {host}) go directly from this computer to {host} under {lender}\'s limits ({remaining}/{max} turns left). Only numeric turn and token counts are reported back to {lender}. Capabilities: {caps}.')
              .replace(/\{lender\}/g, pending.lender_name || pending.lender_fingerprint.slice(0, 12))
              .replace(/\{provider\}/g, pending.provider)
              .replace(/\{host\}/g, pHostLabel)
              .replace('{remaining}', String(pRemaining))
              .replace('{max}', String(pending.max_turns))
              .replace('{caps}', pCaps),
            status: { text: klText('keyLeaseDeliveredP2pTag', 'Delivered over peer connection'), variant: 'info' },
            content: [
              rows([
                switchRow(
                  'settings-key-lease-pending-disclosure-row-' + pending.lease_id,
                  klText('keyLeaseDisclosureAckLabel', 'I understand prompts go directly to this provider'),
                  klText('keyLeaseDisclosureAckHelp', 'Only numeric turn and token counts are shared back with the lender.'),
                  pAck,
                  busy,
                  { id: 'settings-key-lease-pending-disclosure-' + pending.lease_id, 'data-lease-id': pending.lease_id, 'data-dialog-action': 'key-lease-toggle-pending-disclosure' },
                ),
              ]),
            ],
            actions: [
              ui.action('key-lease-delete-borrowed', klText('keyLeaseDecline', 'Decline'), 'secondary', busy, { 'data-lease-id': pending.lease_id }),
              ui.action('key-lease-confirm-pending', klText('keyLeaseAcceptConfirm', 'Accept lent key'), 'primary', busy || !pAck, { 'data-lease-id': pending.lease_id }),
            ],
            attributes: { 'data-key-lease-pending-row': pending.lease_id },
          }));
        }
        if (kl.importOpen) {
          const importNodes = [
            ui.field(
              klText('keyLeaseImportTokenLabel', 'Sealed grant token'),
              kl.importToken || '',
              klText('keyLeaseImportTokenHelp', 'Paste a sealed grant (pklease2…) shared by a peer.'),
              { tagName: 'textarea', rows: 3, disabled: busy, attributes: { id: 'settings-key-lease-import-token', spellcheck: 'false', 'data-key-lease-import-field': 'grant_token', 'data-dialog-action': 'key-lease-form-input' } },
            ),
            ui.Signal.actionGroup({
              document: ui.document,
              actions: [
                ui.action('key-lease-cancel-import', klText('action.cancel', 'Cancel'), 'secondary', busy, { id: 'settings-key-lease-cancel-import-btn' }),
                ui.action('key-lease-preview-import', klText('keyLeaseCheckGrant', 'Check grant'), 'primary', busy, { id: 'settings-key-lease-preview-btn' }),
              ],
            }),
          ];
          if (kl.importPreview) {
            const p = kl.importPreview;
            const pRegionLabel = resolveLeaseRegionLabel(p);
            const pHostLabel = formatLeaseHost(p);
            const pNoticeHostLabel = formatNoticeHost(p);
            const caps = [
              p.allow_web_search ? klText('keyLeaseCapWeb', 'Web search enabled') : klText('keyLeaseCapNoWeb', 'Web search off'),
              p.allow_file_uploads ? klText('keyLeaseCapFiles', 'File uploads enabled') : klText('keyLeaseCapNoFiles', 'File uploads off'),
            ].join(' · ');
            const factRows = [
              [klText('keyLeaseProviderLabel', 'AI provider'), p.provider],
              [klText('keyLeaseModelsLabel', 'Allowed models'), (p.allowed_models || []).join(', ')],
              [klText('keyLeaseEndpointLabel', 'Destination host'), pHostLabel],
              ...(pRegionLabel ? [[klText('keyLeaseRegionLabel', 'Endpoint region'), pRegionLabel]] : []),
              [klText('keyLeaseTurnsLabel', 'Remaining turns'), `${p.turns_remaining} / ${p.max_turns}`],
            ];
            importNodes.push(ui.notice({
              id: 'settings-key-lease-preuse-disclosure',
              title: klText('keyLeasePreUseTitle', 'Review direct connection before accepting'),
              detail: klText('keyLeasePreUseDetail', 'Prompts using "{lender}" ({provider}, {host}) go directly from this computer to {host} under {lender}\'s limits ({remaining}/{max} turns left). Only numeric turn and token counts are reported back to {lender}. Capabilities: {caps}.')
                .replace(/\{lender\}/g, p.lender_name || p.lender_fingerprint.slice(0, 12))
                .replace(/\{provider\}/g, p.provider)
                .replace(/\{host\}/g, pNoticeHostLabel)
                .replace('{remaining}', String(p.turns_remaining))
                .replace('{max}', String(p.max_turns))
                .replace('{caps}', caps),
              status: p.custom_endpoint
                ? { text: klText('keyLeaseCustomHostTag', 'Custom host'), variant: 'caution' }
                : { text: pRegionLabel ? `${p.provider} · ${pRegionLabel}` : p.provider, variant: 'info' },
              content: [ui.facts(factRows)],
            }));
            importNodes.push(rows([
              switchRow(
                'settings-key-lease-disclosure-row',
                klText('keyLeaseDisclosureAckLabel', 'I understand prompts go directly to this provider'),
                klText('keyLeaseDisclosureAckHelp', 'Only numeric turn and token counts are shared back with the lender.'),
                Boolean(kl.disclosureAcknowledged),
                busy,
                { id: 'settings-key-lease-disclosure-switch', 'data-dialog-action': 'key-lease-toggle-disclosure' },
              ),
            ]));
            importNodes.push(ui.Signal.actionGroup({
              document: ui.document,
              actions: [
                ui.action('key-lease-accept', klText('keyLeaseAcceptConfirm', 'Accept lent key'), 'primary', busy || !Boolean(kl.disclosureAcknowledged), { id: 'settings-key-lease-accept-btn' }),
              ],
            }));
          }
          borrowedContent.push(ui.Signal.dialogBody({
            document: ui.document,
            className: 'dialog-body--sections',
            attributes: { id: 'settings-key-lease-import-form' },
            content: importNodes,
          }));
        }
        borrowedContent.push(rows(borrowed.map(lease => {
          const remaining = Math.max(0, Number(lease.max_turns || 0) - Number(lease.turns_used || 0));
          return {
            id: 'settings-key-lease-borrowed-' + lease.lease_id,
            title: klText('keyLeaseBorrowedByTitle', 'Lent by {name}').replace('{name}', lease.lender_name || lease.lender_fingerprint.slice(0, 12)),
            detail: [
              `${lease.provider} · ${(lease.allowed_models || []).join(', ')}`,
              `${remaining}/${lease.max_turns} ${klText('keyLeaseRemainingSuffix', 'remaining')}`,
              `${Number(lease.total_tokens || 0)} ${klText('keyLeaseTotalTokensLabel', 'total tokens')}`,
              formatLeaseHost(lease),
            ].join(' · '),
            status: statusMeta(lease.status),
            trailing: ui.Signal.actionGroup({
              document: ui.document,
              actions: [ui.action('key-lease-delete-borrowed', klText('action.remove', 'Remove'), 'danger-secondary', busy, { 'data-lease-id': lease.lease_id })],
            }),
            listAttributes: { 'data-key-lease-borrowed-row': lease.lease_id, 'data-lease-status': lease.status },
          };
        }), {
          title: klText('keyLeaseBorrowedEmpty', 'No borrowed keys yet'),
          supporting: klText('keyLeaseBorrowedEmptyHelp', 'Offers sent over peer connections appear here automatically so you can use a peer’s quota without seeing their key.'),
        }));
        const borrowedGroup = group(
          klText('keyLeaseBorrowedTitle', 'Borrowed from peers'),
          klText('keyLeaseBorrowedSupporting', 'Keys lent to this identity appear under Lent by peers in your model picker.'),
          borrowedContent,
          [
            ui.action('key-lease-sync-received', klText('keyLeaseCheckOffers', 'Check offers'), 'secondary', busy, { id: 'settings-key-lease-sync-btn' }),
            ui.action('key-lease-open-import', klText('keyLeaseOpenImport', 'Import offline token…'), 'quiet', busy || Boolean(kl.importOpen), { id: 'settings-key-lease-import-open-btn' }),
          ],
          { id: 'settings-key-leases-borrowed' },
        );
        detail = [lentGroup, borrowedGroup];
      }
    } else if (page === 'providers') {
      pageLead = text('providersHelp', 'Choose which providers appear in model menus, whether they can search the web, and which regional endpoint they use.');
      const hosted = (model.cloudModels || []).filter(cloud => !['openai','anthropic','xai','gemini'].includes(cloud.provider) && !/^(openai|anthropic|xai|gemini)\//.test(cloud.id));
      const showCloudGroup = hosted.length > 0 || Boolean(model.catalogueError);
      const refreshBtn = ui.action('refresh-cloud-catalogue', text('refreshCatalogue', 'Refresh models'), 'secondary');
      const providers = model.providers || [];
      const anyEnabled = providers.some(provider => provider.enabled);
      const providerCards = providers.map(provider => {
        const providerRows = [
          switchRow(
            provider.id,
            text('providerShowInMenus', 'Show in model menus'),
            [(provider.models || []).map(entry => entry.title).join(' · '), provider.error].filter(Boolean).join(' · '),
            provider.enabled,
            false,
            { id: 'settings-provider-' + provider.id, 'data-dialog-action': 'set-provider-visible', 'data-model-provider': provider.id },
          ),
        ];
        if (provider.webSearch) {
          providerRows.push(switchRow(
            'web-search-' + provider.id,
            text('webSearchGroup', 'Web search'),
            text('providerWebSearchHelp', 'Let models search the web with this provider’s own search.'),
            provider.webSearch.enabled,
            false,
            { id: 'settings-web-search-' + provider.id, 'data-dialog-action': 'set-provider-web-search', 'data-web-search-provider': provider.id },
          ));
        }
        const cardContent = [rows(providerRows)];
        if (provider.endpoint) {
          const locked = Boolean(provider.endpoint.locked);
          const selected = locked ? 'global' : (provider.endpoint.selected || 'global');
          const selectAttrs = {
            id: 'settings-endpoint-' + provider.id,
            'data-dialog-action': 'set-provider-endpoint',
            'data-endpoint-provider': provider.id,
            ...(locked ? { disabled: 'disabled' } : {}),
          };
          const field = ui.field(
            text('endpointsRegionField', 'Endpoint region'),
            selected,
            locked
              ? (provider.endpoint.lockedReason || text('providerEndpointLockedChatGpt', 'ChatGPT sign-in uses your ChatGPT account’s default OpenAI endpoint. Switch OpenAI to an API key to choose a regional endpoint.'))
              : text('providerEndpointHelp', 'Some regions require a matching account or API key, and older models may not be available in every region.'),
            {
              tagName: 'select',
              attributes: selectAttrs,
              content: (provider.endpoint.options || []).map(opt => ui.Signal.node('option', {
                document: ui.document,
                text: opt.label,
                attributes: opt.id === selected ? { value: opt.id, selected: 'selected' } : { value: opt.id },
              })),
            },
          );
          const select = field.querySelector('select');
          select.value = selected;
          if (locked) select.disabled = true;
          root.PapyrusSelect.enhanceSelect(select, { document: ui.document, Signal: ui.Signal, underline: true, emphasis: 'regular' });
          const trigger = field.querySelector('.cselect-trigger');
          if (trigger) {
            trigger.id = 'settings-endpoint-' + provider.id + '-trigger';
            trigger.setAttribute('aria-label', provider.title);
            if (locked) trigger.disabled = true;
            const label = field.querySelector('label');
            if (label) label.setAttribute('for', trigger.id);
          }
          cardContent.push(field);
        }
        return group(provider.title, null, cardContent, [], { 'data-settings-provider-card': provider.id });
      });
      detail = [
        !anyEnabled ? ui.notice({
          id: 'settings-providers-empty-notice',
          title: text('noProviders', 'Enable a provider in Settings to choose a model.'),
          detail: text('providersHelp', 'Choose which providers appear in model menus. Saved keys and conversation choices are kept.'),
          attributes: { role: 'status' },
        }) : null,
        ...providerCards,
        !showCloudGroup ? ui.Signal.actionGroup({ document: ui.document, actions: [refreshBtn] }) : null,
        (model.localModels || []).length ? group(text('nativeModels', 'Papyrus local models'), text('localModelsHelp', 'Choose which supported local models may load when used. Downloaded files and conversations are kept.'),
          rows(model.localModels.map(local => switchRow(local.id, local.title, local.detail, local.enabled, false, { id: 'settings-local-model-' + local.id, 'data-dialog-action': 'set-local-model-enabled', 'data-local-model': local.id })))) : null,
        showCloudGroup ? group(text('cloudCatalogue', 'Ollama Cloud models'), model.catalogueError || text('cloudCatalogueHelp', 'Choose which Ollama Cloud models appear in model menus. Refresh to discover current choices; new models start off.'),
          rows(hosted.map(cloud => switchRow(cloud.id, cloud.title, cloud.detail, cloud.enabled, false, { id: 'settings-cloud-model-' + cloud.id, 'data-dialog-action': 'set-cloud-model-visible', 'data-cloud-model': cloud.id },
            { trailing: [ui.action('open-model-card', text('modelCard', 'Model card'), 'secondary', !cloud.modelCardUrl, { 'data-cloud-model-card': cloud.id })] }))),
          [refreshBtn]) : null,
      ].filter(Boolean);
    } else if (page === 'models') {
      const picker = settingsModelPicker('set-default-model', 'settings-default', 'writing', model.writingListing, model.defaultChoice);
      pageLead = text('defaultHelp', 'Used for new documents in the current identity. Existing conversations keep their own choices.');
      const writingGroup = group(text('defaultModelTitle', 'Writing model'), null, [picker]);
      const speech = model.speechSettings;
      if (speech && !(model.capabilities && model.capabilities.web_host)) {
        const selected = speech.model === 'nemotron' ? 'nemotron' : 'voxtral';
        const available = Array.isArray(speech.available_models)
          ? speech.available_models
          : [{ id: 'voxtral', supported: true }, { id: 'nemotron', supported: true }];
        const nemotronSupported = available.some(entry => entry.id === 'nemotron' && entry.supported);
        const speechOptions = [
          ['voxtral', text('speechModelVoxtral', 'Voxtral')],
          ...(nemotronSupported || selected === 'nemotron'
            ? [['nemotron', text('speechModelNemotron', 'Nemotron 3.5')]]
            : []),
        ];
        const speechField = ui.field(
          text('speechModelLabel', 'Speech recognition model'),
          selected,
          text('speechModelHelp', 'Used for chat dictation and ambient listening. Switching happens while listening is stopped.'),
          {
            tagName: 'select',
            disabled: Boolean(model.busy) || !nemotronSupported,
            attributes: { id: 'settings-speech-model', 'data-dialog-action': 'set-speech-model' },
            content: speechOptions.map(([value, label]) => ui.Signal.node('option', {
              document: ui.document,
              text: label,
              attributes: value === selected ? { value, selected: 'selected' } : { value },
            })),
          },
        );
        const speechSelect = speechField.querySelector('select');
        speechSelect.value = selected;
        root.PapyrusSelect.enhanceSelect(speechSelect, { document: ui.document, Signal: ui.Signal, underline: true, emphasis: 'regular' });
        const speechTrigger = speechField.querySelector('.cselect-trigger');
        if (speechTrigger) {
          speechTrigger.id = 'settings-speech-model-trigger';
          speechTrigger.setAttribute('aria-label', text('speechModelLabel', 'Speech recognition model'));
          const speechLabel = speechField.querySelector('label');
          if (speechLabel) speechLabel.setAttribute('for', speechTrigger.id);
        }
        const speechNodes = [speechField];
        if (speech.state === 'preparing') {
          const total = Number(speech.total_bytes || 0);
          const done = Number(speech.done_bytes || 0);
          const progressLabel = total > 0
            ? text('speechModelPreparing', 'Downloading {done} of {total}…')
              .replace('{done}', vaultSize(done, model.locale))
              .replace('{total}', vaultSize(total, model.locale))
            : text('speechModelLoading', 'Getting speech input ready…');
          speechNodes.push(ui.Signal.progress({
            document: ui.document,
            value: total > 0 ? done : null,
            max: total > 0 ? total : null,
            label: progressLabel,
            attributes: { 'data-speech-progress': '', 'data-phase': 'preparing', 'aria-label': progressLabel },
          }));
        } else if (speech.state === 'loading') {
          const progressLabel = text('speechModelLoading', 'Getting speech input ready…');
          speechNodes.push(ui.Signal.progress({
            document: ui.document,
            label: progressLabel,
            attributes: { 'data-speech-progress': '', 'data-phase': 'loading', 'aria-label': progressLabel },
          }));
        } else if (speech.state === 'ready') {
          speechNodes.push(ui.Signal.node('p', {
            document: ui.document,
            className: 'caption',
            text: text('speechModelReady', 'Ready on this computer.'),
            attributes: { id: 'settings-speech-status', role: 'status' },
          }));
        } else if (speech.state === 'failed') {
          speechNodes.push(ui.Signal.node('p', {
            document: ui.document,
            className: 'field-group-error',
            text: text('speechModelFailed', 'Speech input could not be prepared: {fact}').replace('{fact}', speech.fact || ''),
            attributes: { id: 'settings-speech-status', role: 'alert' },
          }));
        }
        if (speech.error) {
          speechNodes.push(ui.Signal.node('p', {
            document: ui.document,
            className: 'field-group-error',
            text: speech.error,
            attributes: { id: 'settings-speech-error', role: 'alert' },
          }));
        }
        if (selected === 'nemotron' && !speech.revisionEnabled) {
          speechNodes.push(ui.notice({
            id: 'settings-speech-nemotron-notice',
            title: text('speechNemotronNoticeTitle', 'Transcript revision recommended'),
            detail: text('speechNemotronNoticeDetail', 'Nemotron 3.5 runs fast on this computer and handles punctuation well, though turning on transcript revision helps clean up specialized words during ambient listening.'),
            actions: model.ambientAdmitted
              ? [ui.action('open-ambient-settings', text('speechNemotronNoticeAction', 'Open Ambient listening'), 'secondary', false)]
              : [],
          }));
        }
        detail = [writingGroup, group(text('speechModelTitle', 'Speech input'), null, speechNodes)];
      } else {
        detail = writingGroup;
      }
    } else if (page === 'default-style') {
      const defaultStyleFieldLabel = text('defaultStyleField', 'Style for new documents');
      const styles = Array.isArray(model.defaultStyles) ? model.defaultStyles : [];
      const selectedStyle = styles.some(entry => entry && entry.key === model.defaultStyle)
        ? model.defaultStyle
        : (styles[0] && styles[0].key) || model.defaultStyle || '';
      const styleLoading = Boolean(model.defaultStyleLoading);
      const styleDisabled = Boolean(model.busy) || styleLoading || styles.length === 0;
      const styleOptions = styles.length
        ? styles.map(entry => ui.Signal.node('option', {
            document: ui.document,
            text: entry.label || entry.key,
            attributes: entry.key === selectedStyle
              ? { value: entry.key, selected: 'selected' }
              : { value: entry.key },
          }))
        : [ui.Signal.node('option', {
            document: ui.document,
            text: styleLoading ? text('defaultStyleLoading', 'Loading styles…') : '—',
            attributes: { value: '', selected: 'selected' },
          })];
      const styleField = ui.field(
        defaultStyleFieldLabel,
        selectedStyle,
        null,
        {
          tagName: 'select',
          disabled: styleDisabled,
          attributes: {
            id: 'settings-default-style-select',
            'aria-label': defaultStyleFieldLabel,
            'data-dialog-action': 'set-default-style',
          },
          content: styleOptions,
        },
      );
      styleField.setAttribute('data-settings-default-style-control', '');
      const styleSelect = styleField.querySelector('select');
      if (styleSelect && styles.length > 0) styleSelect.value = selectedStyle;
      root.PapyrusSelect?.enhanceSelect?.(styleSelect, {
        document: ui.document,
        Signal: ui.Signal,
        underline: true,
        emphasis: 'regular',
      });
      const styleTrigger = styleField.querySelector('.cselect-trigger');
      if (styleTrigger) {
        styleTrigger.id = 'settings-default-style-trigger';
        styleTrigger.setAttribute('aria-label', defaultStyleFieldLabel);
        const styleLabel = styleField.querySelector('label');
        if (styleLabel) styleLabel.setAttribute('for', styleTrigger.id);
      }
      pageLead = text('defaultStyleHelp', 'Used when you create a new document with the current identity. Existing documents keep their current style.');
      detail = group(text('defaultStyleGroup', 'New documents'), null, [styleField]);
    } else if (page === 'preparation') {
      const preparation = model.preparation;
      const status = preparation && preparation.status;
      const configuration = status && status.configuration;
      const prepChoice = 'preparationChoice' in model ? model.preparationChoice : (configuration && configuration.choice) || null;
      const picker = settingsModelPicker('set-preparation-model', 'settings-preparation', 'library_preparation', model.preparationListing, prepChoice, { disabled: model.busy || !configuration });
      const prepGroup = (model.preparationListing && Array.isArray(model.preparationListing.providers) ? model.preparationListing.providers : [])
        .find(entry => Array.isArray(entry.models) && entry.models.some(row => prepChoice && row.ref === prepChoice.model && row.status === 'ready'));
      const selectionReady = Boolean(prepChoice && prepGroup);
      const rawPhase = status ? (copy.preparationStates || {})[status.state] || status.state : text('toolsLoading', 'Loading…');
      const phase = rawPhase ? rawPhase.charAt(0).toUpperCase() + rawPhase.slice(1) : rawPhase;
      const counts = status && status.eligible !== null ? text('preparationCounts', '{completed} ready · {queued} queued · {failed} failed · {eligible} eligible').replace('{completed}',status.completed).replace('{queued}',status.queued).replace('{failed}',status.failed).replace('{eligible}',status.eligible) : null;
      pageLead = text('preparationHelp', 'Summarize active saved documents in the current identity. Hosted models receive this content and may incur API charges. Your writing model stays unchanged.');
      detail = [
        group(text('preparationEnabled','Automatic summaries'), null, [rows([switchRow('settings-preparation-switch', text('preparationEnabledRow', 'Summarize documents automatically'), null, configuration && configuration.enabled, model.busy || !selectionReady,
          { id: 'settings-preparation-enabled', 'data-dialog-action': 'set-preparation-enabled' })]), picker]),
        group(text('preparationStatusTitle', 'Progress'), null, rows([{ id: 'settings-preparation-status-row', title: phase, detail: counts, listAttributes: { id: 'settings-preparation-status', role: 'status' },
            content: status && status.last_error ? ui.notice({ title: text('preparationProblem','Preparation needs attention'), detail: status.last_error }) : null }]),
          configuration ? [ui.action('set-preparation-paused', configuration.paused ? text('preparationResume','Resume') : text('preparationPause','Pause'), 'secondary', model.busy || !configuration.enabled), ui.action('retry-preparation',text('preparationRetry','Retry'),'secondary',model.busy || !(status.failed || status.folders?.failed))] : []),
      ];
    } else if (page === 'ambient') {
      // REQ-PAP-364 / DET-PAP-358: feedback model (with the online-provider
      // notice) and timing: after silence or at a fixed interval.
      const ambient = model.ambient || null;
      const disabled = Boolean(model.busy) || !ambient;
      const feedbackChoice = 'ambientFeedbackChoice' in model ? model.ambientFeedbackChoice : (ambient && ambient.choice) || null;
      const feedbackListing = model.ambientFeedbackListing || { function: 'ambient_feedback', catalogue_loading: false, providers: [] };
      const timing = ambient ? ambient.timing : { mode: 'silence', silence_seconds: 3, interval_seconds: 120 };
      const limits = ambient ? ambient.limits : { silence_seconds: [2, 30], interval_seconds: [60, 300] };
      const feedbackPicker = settingsModelPicker('set-ambient-model', 'settings-ambient', 'ambient_feedback', feedbackListing, feedbackChoice, { disabled, allowNone: true });
      const feedbackGroup = feedbackChoice && feedbackChoice.model
        ? (feedbackListing.providers || []).find(entry => Array.isArray(entry.models) && entry.models.some(row => row.ref === feedbackChoice.model))
        : null;
      const chosenRuns = feedbackGroup ? feedbackGroup.runs : null;
      const chosenProviderSlug = feedbackChoice && feedbackChoice.model ? feedbackChoice.model.split('/')[0] : '';
      const providerName = (feedbackGroup && feedbackGroup.name)
        || (root.PapyrusModelProviders && root.PapyrusModelProviders.displayName(chosenProviderSlug))
        || chosenProviderSlug;
      const isOnlineFeedback = Boolean(feedbackChoice && feedbackChoice.model)
        && (chosenRuns ? chosenRuns !== 'this_computer' && chosenRuns !== 'local' : !['papyrus', 'mistralrs', 'prism', 'local'].includes(chosenProviderSlug));
      const notice = isOnlineFeedback ? ui.notice({ id: 'settings-ambient-cloud-notice', title: text('ambientCloudNotice', 'The transcript is sent to {provider}').replace('{provider}', providerName),
        detail: text('ambientCloudNoticeHelp', 'Audio never leaves this computer. Choose a model on this computer to keep the transcript here as well.') }) : null;
      const mode = timing.mode === 'interval' ? 'interval' : 'silence';
      const timingField = ui.field(text('ambientTiming', 'When to give feedback'), mode, text('ambientTimingHelp', 'Paused time never counts. Both durations are kept when you switch.'), {
        tagName: 'select', disabled,
        attributes: { id: 'settings-ambient-timing', 'data-dialog-action': 'set-ambient-timing-mode' },
        content: [['silence', text('ambientSilence', 'After silence')], ['interval', text('ambientInterval', 'At a fixed interval')]].map(([value, label]) => ui.Signal.node('option', { document: ui.document, text: label, attributes: { value } })),
      });
      const timingSelect = timingField.querySelector('select');
      timingSelect.value = mode;
      root.PapyrusSelect.enhanceSelect(timingSelect, { document: ui.document, Signal: ui.Signal, underline: true, emphasis: 'regular' });
      const timingTrigger = timingField.querySelector('.cselect-trigger');
      timingTrigger.id = 'settings-ambient-timing-trigger';
      timingTrigger.setAttribute('aria-label', text('ambientTiming', 'When to give feedback'));
      timingField.querySelector('label').setAttribute('for', timingTrigger.id);
      const [min, max] = limits[mode + '_seconds'];
      const seconds = ui.field(mode === 'interval' ? text('ambientIntervalField', 'Time between feedback (seconds)') : text('ambientSilenceField', 'Silence before feedback (seconds)'),
        String(timing[mode + '_seconds']),
        (mode === 'interval' ? text('ambientIntervalHelp', 'Feedback is requested this often while Papyrus listens, if something new was said. {min}–{max} seconds.') : text('ambientSilenceHelp', 'Feedback is requested once nobody has spoken for this long. {min}–{max} seconds.')).replace('{min}', min).replace('{max}', max),
        { type: 'number', disabled, attributes: { id: 'settings-ambient-seconds', 'data-dialog-action': 'set-ambient-timing-seconds', 'data-dialog-event': 'change', 'data-ambient-mode': mode, min, max, step: 1, inputmode: 'numeric' } });
      if (model.ambientError) seconds.appendChild(ui.Signal.node('p', { document: ui.document, className: 'field-group-error', text: model.ambientError, attributes: { role: 'alert', id: 'settings-ambient-seconds-error' } }));
      // Issue #1106 / DET-PAP-358: what feedback to offer, for new conversations.
      const instructionsLimit = ambient && ambient.limits && ambient.limits.instructions_chars || 1000;
      const locale = (ui.document.documentElement && ui.document.documentElement.lang) || undefined;
      const counted = (value) => text('ambientInstructionsCount', '{count} of {max} characters')
        .replace('{count}', Array.from(value).length.toLocaleString(locale)).replace('{max}', instructionsLimit.toLocaleString(locale));
      const instructionsText = ambient ? ambient.instructions || '' : '';
      const instructionsField = ui.field(text('ambientInstructions', 'Feedback instructions'), instructionsText,
        text('ambientInstructionsHelp', 'Say what feedback you want. New conversations start from this; clear it to use Papyrus\'s own instructions.'),
        { tagName: 'textarea', rows: 5, disabled, attributes: { id: 'settings-ambient-instructions', maxlength: String(instructionsLimit), 'data-dialog-action': 'set-ambient-instructions', 'data-dialog-event': 'change' } });
      const instructionsCount = ui.Signal.node('p', { document: ui.document, className: 'caption', text: counted(instructionsText), attributes: { id: 'settings-ambient-instructions-count', 'aria-live': 'polite' } });
      const instructionsArea = instructionsField.querySelector('textarea');
      if (instructionsArea && typeof instructionsArea.addEventListener === 'function') instructionsArea.addEventListener('input', () => { instructionsCount.textContent = counted(instructionsArea.value); });
      instructionsField.appendChild(instructionsCount);
      // Issue #1114: background revision of the transcript, with its own model.
      const revision = ambient && ambient.revision ? ambient.revision : { enabled: false, choice: null };
      const microphone = ambient && ambient.microphone ? ambient.microphone : { auto_gain: false, noise_suppression: false };
      const revisionChoice = 'ambientRevisionChoice' in model ? model.ambientRevisionChoice : revision.choice || null;
      const revisionListing = model.ambientRevisionListing || { function: 'ambient_revision', catalogue_loading: false, providers: [] };
      const revisionOff = disabled || !revision.enabled;
      const revisionPicker = settingsModelPicker('set-ambient-revision-model', 'settings-ambient-revision', 'ambient_revision', revisionListing, revisionChoice, { disabled: revisionOff, allowNone: true });
      const nemotronRevisionNotice = model.speechSettings && model.speechSettings.model === 'nemotron' && !revision.enabled
        ? ui.notice({
            id: 'settings-ambient-nemotron-revision-notice',
            title: text('ambientNemotronRevisionTitle', 'Transcript revision recommended for Nemotron 3.5'),
            detail: text('ambientNemotronRevisionDetail', 'Turn on transcript revision in Settings › Ambient listening to automatically refine misheard words and names after they are spoken.'),
          })
        : null;
      pageLead = text('ambientHelp', 'Papyrus listens to a conversation, writes it down and offers feedback. These choices apply to new conversations.');
      detail = [
        group(text('ambientTranscriptTitle', 'Transcript'), null, [rows([
          switchRow('settings-ambient-diarization-row', text('ambientDiarization', 'Tell speakers apart'), text('ambientDiarizationHelp', 'Applies to new conversations.'), ambient ? ambient.diarization !== false : true, disabled,
            { id: 'settings-ambient-diarization', 'data-dialog-action': 'set-ambient-diarization' }),
          switchRow('settings-ambient-revision-row', text('ambientRevision', 'Revise the transcript'), text('ambientRevisionHelp', 'A model corrects misheard words, names and speakers about a minute after they were said. Revised passages are marked, and the original stays viewable.'), revision.enabled, disabled,
            { id: 'settings-ambient-revision', 'data-dialog-action': 'set-ambient-revision' }),
        ]), revisionPicker, nemotronRevisionNotice].filter(Boolean)),
        // Issue #1369: how the microphone records.
        group(text('ambientMicrophoneTitle', 'Microphone'), null, rows([
          switchRow('settings-ambient-auto-gain-row', text('ambientAutoGain', 'Automatic volume'), text('ambientAutoGainHelp', 'Raises quiet voices to an even level. Applies the next time listening opens.'), microphone.auto_gain === true, disabled,
            { id: 'settings-ambient-auto-gain', 'data-dialog-action': 'set-ambient-auto-gain' }),
          switchRow('settings-ambient-noise-suppression-row', text('ambientNoiseSuppression', 'Reduce background noise'), text('ambientNoiseSuppressionHelp', 'Filters out steady noise such as fans or hum. Applies the next time listening opens.'), microphone.noise_suppression === true, disabled,
            { id: 'settings-ambient-noise-suppression', 'data-dialog-action': 'set-ambient-noise-suppression' }),
        ])),
        group(text('ambientInstructionsTitle', 'What feedback to give'), null, instructionsField),
        group(text('ambientModelTitle', 'Feedback model'), text('ambientModelHelp', 'The model that offers feedback while Papyrus listens. Your writing model is not affected.'), [feedbackPicker, notice]),
        group(text('ambientTimingTitle', 'Feedback timing'), null, [timingField, seconds]),
        ambient ? null : ui.Signal.node('p', { document: ui.document, text: text('toolsLoading', 'Loading settings…'), attributes: { role: 'status' } }),
      ].filter(Boolean);
    } else if (page === 'plugins' && model.pluginView && model.pluginView.state !== 'Library') {
      // Issue #1143: a plugin screen opens inside the pane. The plugin
      // composition renders it; its detail column (or single body) is lifted
      // here, so the plugin owner keeps its anatomy and actions.
      const view = root.PapyrusSignalDialogs.render('agent-plugins-dialog', { Signal: ui.Signal, document: ui.document, mode: options.mode, state: model.pluginView.state, model: model.pluginView.model || {} });
      const column = view.querySelector('.dialog-split-view__detail');
      const scope = column || view.querySelector('.dialog-scroll-body');
      const footer = column ? column.querySelector('.dialog-split-view__actions .dialog-actions') : Array.from(scope.children).find(part => part.classList.contains('dialog-actions'));
      const toolbar = column ? column.querySelector('.dialog-split-view__toolbar .dialog-actions') : null;
      const parts = column
        ? Array.from(column.querySelectorAll('.dialog-split-view__content, .dialog-split-view__settings-content')).flatMap(region => Array.from(region.children))
        : Array.from(scope.children).filter(part => part !== footer);
      const heading = column ? column.querySelector('.dialog-split-view__detail-heading') : null;
      const viewTitle = view.querySelector('.dialog-titlebar h2, .dialog-titlebar h1, .dialog-titlebar [id$="-title"]');
      const title = (heading && heading.querySelector('h3') ? heading.querySelector('h3').textContent : '') || (viewTitle ? viewTitle.textContent : '');
      const badges = heading ? Array.from(heading.querySelectorAll('.badge')) : [];
      // Issue #1147: the way back is a button at the top of the plugin screen,
      // one level up: a skill or server returns to its plugin, everything else
      // to the list. The plugin's trail is all plugins › plugin › child.
      const trail = Array.isArray(model.pluginView.model && model.pluginView.model.navigation) ? model.pluginView.model.navigation.slice(1) : [];
      const parent = trail.length > 1 ? trail[trail.length - 2] : null;
      const back = ui.Signal.button({ document: ui.document, variant: 'quiet', leadingSymbol: 'arrow_back',
        text: parent ? text('pluginsBackTo', 'Back to {name}').replace('{name}', parent.label) : text('pluginsBackAll', 'Back to all Agent Plugins / MCP'),
        onClick: (parent ? parent.onClick : model.onPluginsBack) || undefined, attributes: { 'data-plugin-back': parent ? 'plugin' : 'list' } });
      pageLead = null;
      pageBack = ui.Signal.actionGroup({ document: ui.document, align: 'start', actions: [back], attributes: { 'data-settings-back': '' } });
      detail = [toolbar ? ui.Signal.actionGroup({ document: ui.document, actions: Array.from(toolbar.children) }) : null,
        ui.card({ title, badges, content: parts, actions: footer ? Array.from(footer.children) : [], attributes: { 'data-settings-group': '', 'data-plugin-screen': model.pluginView.state } })].filter(Boolean);
    } else if (page === 'plugins') {
      // Issue #1143: the installed plugins in place; one opens inside the pane.
      const plugins = model.plugins || { items: [] };
      pageLead = text('pluginsHelp', 'Plugins add assistant skills and MCP servers. Installed code stays off until you enable it.');
      detail = group(text('pluginsInstalled', 'Installed plugins'), null, rows((plugins.items || []).map(item => ({
        id: 'settings-plugin-' + item.id, title: item.title, detail: item.detail,
        status: item.status ? { text: item.status, variant: item.variant || 'outline' } : null,
        interactive: true, attributes: { 'data-dialog-action': 'open-plugin', 'data-plugin-id': item.id },
      })), { title: text('pluginsEmpty', 'No plugins installed'), supporting: text('pluginsEmptyHelp', 'Choose an Agent Plugin folder to review it before anything is installed.') }),
        [ui.action('install-plugin', text('installPlugin', 'Install a plugin'), 'primary')]);
    } else if (page === 'storage') {
      // Issue #1143: the library's protection, location and recovery in place.
      pageLead = text('storageHelp', 'Review library protection, location, verification and recovery.');
      const storageView = model.storage ? root.PapyrusSignalDialogs.render('storage-dialog', { Signal: ui.Signal, document: ui.document, mode: options.mode, model: { ...model.storage, copy: model.storage.copy || {} } }) : null;
      const storageBody = storageView ? storageView.querySelector('.dialog-scroll-body') : null;
      // The storage composition owns its message rules; Settings shows its message.
      const storageMessage = storageView ? storageView.querySelector('.dialog-titlebar-feedback .snackbar') : null;
      const storageText = storageMessage && storageMessage.querySelector('.card__supporting');
      if (storageText && storageText.textContent.trim()) pageFeedback = { text: storageText.textContent.trim(), kind: storageMessage.getAttribute('data-kind') || 'info' };
      const storageParts = storageBody ? Array.from(storageBody.children) : [];
      const storageActions = storageParts.find(part => part.classList.contains('dialog-actions'));
      detail = storageBody
        ? group(text('storageLibrary', 'Library'), null, storageParts.filter(part => part !== storageActions), storageActions ? Array.from(storageActions.children) : [])
        : ui.Signal.node('p', { document: ui.document, text: text('toolsLoading', 'Loading settings…'), attributes: { role: 'status' } });
    } else if (page === 'vault' && model.capabilities && model.capabilities.web_host) {
      const vault = model.vault || {};
      const busy = Boolean(model.busy || vault.busy);
      const linked = Boolean(vault.linked);
      const temporary = Boolean(vault.temporary);
      const pendingMerge = vault.pending_local_merge && vault.pending_local_merge.count > 0 ? vault.pending_local_merge : null;
      const activePair = vault.active_pairing && vault.active_pairing.shortCode ? vault.active_pairing : null;
      const accountLabel = vault.account_id ? String(vault.account_id).slice(0, 12) + '…' : '';
      const vaultRows = (items) => rows(items.filter(Boolean).map((item) => ({ composite: true, setting: true, ...item })));
      pageLead = 'Encrypted multi-device sync for your browser library, identities, and optional AI keys. Your library stays private in this browser from app.papyrusapp.net with local key custody.';
      if (vault.error) pageFeedback = { text: vaultErrorMessage(vault.error.error, vault.error.message), kind: 'error' };
      const webGroups = [];
      if (pendingMerge) {
        const draftWord = pendingMerge.count === 1 ? 'document' : 'documents';
        webGroups.push(ui.notice({
          id: 'settings-vault-merge-notice',
          title: 'Keep your browser drafts?',
          detail: 'This browser already holds ' + pendingMerge.count + ' local ' + draftWord + '. Add them to your Vault library, or discard them and load your Vault.',
          status: { text: 'Action needed', variant: 'caution' },
          actions: [
            ui.action('vault-web-merge-keep', 'Keep drafts & add to Vault', 'primary', busy, { id: 'settings-vault-merge-keep' }),
            ui.action('vault-web-merge-discard', 'Discard drafts & load Vault', 'danger-secondary', busy, { id: 'settings-vault-merge-discard' }),
          ],
        }));
      }
      webGroups.push(ui.notice({
        id: 'settings-vault-web-status',
        title: linked ? 'Vault synced' : (temporary ? 'Temporary memory-only session' : 'Local browser library only'),
        detail: linked
          ? ('Connected to Vault ' + accountLabel + '. Document edits push on save and refresh automatically.')
          : (temporary
            ? 'Nothing is saved to disk on this computer. Pair with a Vault if you want changes saved remotely.'
            : 'Use Papyrus free in this browser with no account, or connect a Vault to sync across Desktop, browsers, and PapyrusMobile.'),
        status: linked ? { text: 'Vault synced', variant: 'success' } : (temporary ? { text: 'Temporary session', variant: 'caution' } : { text: 'Local only', variant: 'outline' }),
        actions: linked ? [
          ui.action('vault-web-sync', 'Sync now', 'secondary', busy, { id: 'settings-vault-sync-now' }),
        ] : [],
      }));
      const pairContent = [
        activePair && activePair.qrDataUri ? ui.Signal.node('img', {
          document: ui.document,
          attributes: {
            id: 'settings-vault-pair-qr',
            'data-vault-pair-qr': '',
            src: activePair.qrDataUri,
            alt: 'Scan this QR code from a connected device to approve this browser',
            width: '192',
            height: '192',
            style: 'max-width:100%;height:auto;border-radius:8px',
          },
        }) : null,
        activePair ? ui.Signal.node('code', {
          document: ui.document,
          text: activePair.shortCode,
          attributes: { id: 'settings-vault-pair-code-out', 'data-vault-pair-code': '' },
        }) : null,
        activePair && activePair.sasCode ? ui.Signal.node('code', {
          document: ui.document,
          text: activePair.sasCode,
          attributes: { id: 'settings-vault-pair-sas', 'data-vault-pair-sas': '' },
        }) : null,
        vault.pair_status ? ui.Signal.node('p', {
          document: ui.document,
          text: vault.pair_status,
          attributes: { id: 'settings-vault-pair-status', role: 'status' },
        }) : null,
      ].filter(Boolean);
      const recoveryField = ui.Signal.field({
        document: ui.document,
        label: 'Recovery code',
        value: vault.webRecoveryInput || '',
        placeholder: 'PV1-...',
        disabled: busy,
        attributes: { id: 'settings-vault-web-recovery-input', autocomplete: 'off', spellcheck: 'false', 'data-dialog-action': 'vault-web-recovery-input' },
      });
      const recoveryStatus = vault.recovery_status
        ? ui.Signal.node('p', { document: ui.document, text: vault.recovery_status, attributes: { id: 'settings-vault-web-recovery-status', role: 'status' } })
        : null;
      webGroups.push(group('Connect to a Vault', null, [vaultRows([
        {
          id: 'settings-vault-web-pair-row',
          title: linked ? 'Pair to a different Vault' : 'Pair this browser from Desktop or another browser',
          detail: 'Generates an 8-character code and QR code to approve on an already-connected device with end-to-end encryption.',
          content: pairContent.length ? pairContent : undefined,
          trailing: [ui.action('vault-web-start-pair', activePair ? 'New pairing code' : 'Generate pairing code', linked ? 'secondary' : 'primary', busy, { id: 'settings-vault-start-pair' })],
        },
        {
          id: 'settings-vault-web-recovery-row',
          title: linked ? 'Switch Vault with Recovery Code' : 'Unlock with Vault Recovery Code',
          detail: 'Enter your PV1-… recovery code when no other signed-in device is nearby.',
          content: recoveryStatus ? [recoveryField, recoveryStatus] : recoveryField,
          trailing: [ui.action('vault-web-recovery-unlock', 'Unlock Vault', 'secondary', busy, { id: 'settings-vault-web-recovery-btn' })],
        },
        linked ? switchRow('settings-vault-pk-sync-row', 'Sync hosted AI provider keys', 'Store your connected AI keys encrypted in your Vault so newly paired browsers can write right away.', vault.provider_key_sync !== false, busy, {
          id: 'settings-vault-pk-sync',
          'data-dialog-action': 'vault-web-pk-sync',
        }) : null,
        vault.is_local_dev && !linked ? {
          id: 'settings-vault-web-dev-row',
          title: 'Local development Vault',
          detail: 'Create a temporary Vault on this local dev server so you can test multi-browser pairing.',
          trailing: [ui.action('vault-web-dev-create', 'Create test Vault', 'secondary', busy, { id: 'settings-vault-dev-create' })],
        } : null,
      ])]));
      webGroups.push(group('This browser', null, [vaultRows([
        {
          id: 'settings-vault-storage-mode',
          title: 'Storage on this browser',
          detail: temporary
            ? 'Memory-only session: everything is cleared when this tab closes.'
            : 'Remembering your encrypted library locally in this browser across reloads.',
          status: { text: temporary ? 'Temporary' : 'Remembered', variant: temporary ? 'caution' : 'outline' },
          trailing: [
            ui.action('vault-web-mode-persistent', 'Remember this browser', temporary ? 'secondary' : 'primary', busy || !temporary, { id: 'settings-vault-mode-persistent' }),
            ui.action('vault-web-mode-temporary', 'Temporary session', temporary ? 'primary' : 'secondary', busy || temporary, { id: 'settings-vault-mode-temporary' }),
          ],
        },
        {
          id: 'settings-vault-wipe-row',
          title: 'Sign out & wipe this browser',
          detail: linked
            ? 'Revokes this browser’s Vault access and removes local browser documents and keys from this computer.'
            : 'Removes local browser documents and keys from this computer.',
          trailing: [ui.action('vault-web-wipe', 'Sign out & wipe this browser', 'danger-secondary', busy, { id: 'settings-vault-wipe' })],
        },
      ])]));
      detail = webGroups;
    } else if (page === 'vault') {
      // REQ-PAP-375 / DET-PAP-373: exactly one state with its controls; the
      // restore section is always present. No string names a kind of computer.
      const vault = model.vault || {};
      const state = vault.state || 'loading';
      const busy = Boolean(model.busy || vault.busy);
      const when = (ms) => ms ? new Date(ms).toLocaleString(model.locale || undefined, { dateStyle: 'medium', timeStyle: 'short' }) : '';
      const count = (value) => Number(value || 0).toLocaleString(model.locale || undefined);
      const savedOn = (ms) => new Date(ms).toLocaleDateString(model.locale || undefined, { dateStyle: 'medium' });
      // A count with its noun in the singular or plural form the language
      // needs; the page's copy formats it, the English below is the fallback.
      const counted = (format, value, one, other) => typeof format === 'function'
        ? format(Number(value || 0))
        : count(value) + ' ' + (Number(value) === 1 ? one : other);
      const documents = (value) => counted(text('vaultDocumentCount', null), value, 'document', 'documents');
      const identities = (value) => counted(text('vaultIdentityCount', null), value, 'identity', 'identities');
      const size = (bytes) => vaultSize(bytes, model.locale);
      pageLead = text('vaultHelp', 'An encrypted backup of your whole library, locked on this computer before it leaves. Only this computer and your recovery code can open it; the Vault sees sizes and times, nothing else.');
      // The not-open page already says it, with what to do (DET-PAP-373, issue #1510): no second message.
      const notOpenRefusal = state === 'not_open' && vault.error && vault.error.error === 'vault_not_open';
      if (vault.error && !notOpenRefusal) pageFeedback = { text: vaultErrorMessage(vault.error.error, vault.error.message), kind: 'error' };
      const warning = text('vaultWarning', 'Papyrus does not keep this code. Nobody can restore your library without this computer or this code, not even Papyrus.');
      // Approved stage 9: every Vault row is a composite settings row (DET-PAP-373).
      const vaultRows = (items) => rows(items.filter(Boolean).map((item) => ({ composite: true, setting: true, ...item })));
      const backupSwitch = (checked) => switchRow('settings-vault-enabled-row', text('vaultKeep', 'Keep this library in the Vault'),
        text('vaultKeepHelp', 'Papyrus backs up by itself a few minutes after you stop making changes. Turning this off stops backups; the stored copy stays until you delete it.'),
        checked, busy, { id: 'settings-vault-enabled', 'data-dialog-action': 'vault-toggle' });
      const groups = [];
      if (state === 'off') {
        groups.push(group(text('vaultBackup', 'Backup'), text('vaultOffHelp', 'Turn on the Vault to keep an encrypted backup of every identity, document, signature and saved person.'), [],
          [ui.action('vault-enable', text('vaultTurnOn', 'Turn on the Vault'), 'primary', busy)]));
        // REQ-PAP-375: with no Vault kept here, this computer's Store connection can be ended.
        if (vault.connected) {
          groups.push(group(text('vaultStore', 'Papyrus Store'), null, [vaultRows([{ id: 'settings-vault-connection', title: text('vaultConnected', 'Connected to the Papyrus Store'),
            detail: text('vaultConnectedHelp', 'This computer can still reach the Papyrus Store with this identity. Disconnect ends that; turning on the Vault connects again.'),
            status: { text: text('vaultConnectedStatus', 'Connected'), variant: 'success' },
            trailing: [ui.action('vault-disconnect', text('vaultDisconnect', 'Disconnect'), 'danger-secondary', busy)] }])]));
        }
      } else if (state === 'not_open') {
        // Access can be granted later; Try again asks the Store again without a restart (DET-PAP-369).
        // The person sends their whole fingerprint to whoever invited them (DET-PAP-373, issue #1510).
        const fingerprint = vault.fingerprint || '';
        const fingerprintLabel = text('vaultFingerprint', 'Your fingerprint');
        groups.push(group(text('vaultBackup', 'Backup'),
          text('vaultNotOpenHelp', 'The Vault is open by invitation for now. Send your fingerprint to the person who invited you; once you are added, choose Try again.'),
          fingerprint ? [vaultRows([{ id: 'settings-vault-fingerprint', title: fingerprintLabel,
            content: ui.Signal.fingerprint({ document: ui.document, value: fingerprint, full: true, label: fingerprintLabel, attributes: { 'data-vault-fingerprint': '' } }) }])] : [],
          [ui.action('vault-copy-fingerprint', text('vaultCopy', 'Copy'), 'quiet', busy || !fingerprint), ui.action('vault-enable', text('vaultTryAgain', 'Try again'), 'primary', busy)]));
      } else if (state === 'recovery_code') {
        const code = vault.recoveryCode || '';
        // The code is shown whole and wraps at its hyphens; a title would truncate it.
        groups.push(group(text('vaultRecoveryCode', 'Recovery code'), warning, [vaultRows([{ id: 'settings-vault-code', title: text('vaultRecoveryCode', 'Recovery code'),
          detail: text('vaultCodeHelp', 'Write it down or save it somewhere safe that is not this computer. It is shown only now.'),
          content: ui.Signal.node('code', { document: ui.document, text: code, attributes: { 'data-vault-recovery-code': '' } }) }])],
          [ui.action('vault-copy-code', text('vaultCopy', 'Copy'), 'quiet', busy || !code), ui.action('vault-save-code', text('vaultSave', 'Save to a file'), 'quiet', busy || !code),
            ui.action('vault-confirm-code', text('vaultSaved', 'I have saved my recovery code'), 'primary', busy)]));
      } else if (state === 'on') {
        const last = vault.last_backup;
        const failure = vault.failure;
        const lastStatus = vault.running ? { text: text('vaultBackingUp', 'Backing up'), variant: 'live' }
          : failure ? { text: text('vaultNotBackedUp', 'Not backed up'), variant: 'caution' }
          : last ? { text: text('vaultUpToDate', 'Up to date'), variant: 'success' } : null;
        const lastDetail = failure && !vault.running ? vaultErrorMessage(failure.code, failure.reason)
          : last ? text('vaultLastDetail', '{when} · {documents} in {identities}').replace('{when}', when(last.finished_ms)).replace('{documents}', documents(last.documents)).replace('{identities}', identities(last.identities))
          : text('vaultNoBackupYet', 'No backup yet.');
        const usage = vault.usage;
        // Issue #1563: a running backup shows its phase and how far it got.
        const running = vaultProgressView(model);
        groups.push(group(text('vaultBackup', 'Backup'), null, [vaultRows([
          backupSwitch(true),
          { id: 'settings-vault-last', title: text('vaultLastBackup', 'Last backup'), detail: lastDetail, status: lastStatus,
            content: running ? ui.Signal.progress({ document: ui.document, value: running.value, max: running.max, label: running.label,
              attributes: { 'data-vault-backup-progress': '', 'data-phase': running.phase, 'aria-label': running.label } }) : undefined,
            trailing: [ui.action('vault-back-up', text('vaultBackUpNow', 'Back up now'), 'quiet', busy || Boolean(vault.running))] },
          usage ? { id: 'settings-vault-space', title: text('vaultSpace', 'Space'), detail: text('vaultSpaceHelp', 'Your early-access space'),
            content: ui.Signal.progress({ document: ui.document, value: usage.used_bytes, max: usage.quota_bytes,
              label: text('vaultSpaceUsed', '{used} of {quota} used').replace('{used}', size(usage.used_bytes)).replace('{quota}', size(usage.quota_bytes)) }) } : null,
        ])]));
        groups.push(group(text('vaultRecoveryCode', 'Recovery code'), null, [vaultRows([{ id: 'settings-vault-code-saved', title: text('vaultRecoveryCode', 'Recovery code'),
          detail: vault.code_saved_ms
            ? text('vaultCodeSavedOn', 'Saved on {date}. Papyrus does not keep it: nobody can restore your library without this computer or this code, not even Papyrus. A new code stops the old one from working.').replace('{date}', savedOn(vault.code_saved_ms))
            : text('vaultCodeKept', 'Papyrus does not keep it: nobody can restore your library without this computer or this code, not even Papyrus. A new code stops the old one from working.'),
          status: { text: text('vaultCodeSaved', 'Saved'), variant: 'success' },
          trailing: [ui.action('vault-new-code', text('vaultNewCode', 'Make a new recovery code'), 'quiet', busy)] }])]));
      } else if (state === 'kept_elsewhere') {
        groups.push(group(text('vaultBackup', 'Backup'), vault.restored
          ? text('vaultRestoredHelp', 'This library was restored from the Vault. Keep backing up from this computer to continue in the same Vault.')
          : text('vaultKeptElsewhere', 'This Vault is now kept by another computer.'), [],
          [ui.action('vault-keep', text('vaultKeepHere', 'Keep backing up from this computer'), 'primary', busy)]));
      } else if (state === 'off_with_copy') {
        groups.push(group(text('vaultBackup', 'Backup'), null, [vaultRows([backupSwitch(false)])],
          [ui.action('vault-delete', text('vaultDelete', 'Delete the Vault\'s copy'), 'danger-secondary', busy)]));
      } else if (state === 'removing') {
        groups.push(group(text('vaultBackup', 'Backup'), text('vaultRemoving', 'The Vault\'s copy is being removed.'), [
          ui.Signal.progress({ document: ui.document, label: text('vaultRemoving', 'The Vault\'s copy is being removed.') })]));
      } else {
        groups.push(ui.Signal.node('p', { document: ui.document, text: text('toolsLoading', 'Loading settings…'), attributes: { role: 'status' } }));
      }
      const inspect = vault.inspect || {};
      const summary = inspect.summary;
      // Issue #1566: a running restore shows its progress and locks its controls.
      const restoring = vaultRestoreView(model);
      // As in the approved stage: the row names the field, so its label is its accessible name only.
      const codeField = ui.Signal.field({ document: ui.document, label: text('vaultRecoveryCode', 'Recovery code'), value: inspect.code || '', placeholder: 'PV1-…', disabled: Boolean(restoring),
        attributes: { id: 'settings-vault-restore-code', autocomplete: 'off', spellcheck: 'false', 'data-dialog-action': 'vault-restore-code' } });
      groups.push(group(text('vaultRestore', 'Restore a library from the Vault'), null, [vaultRows([
        { id: 'settings-vault-restore-entry', title: text('vaultRecoveryCode', 'Recovery code'),
          detail: text('vaultRestoreHelp', 'Enter the code to see what the newest backup holds. Nothing changes until you choose Restore.'),
          content: codeField, trailing: [ui.action('vault-inspect', text('vaultShow', 'Show the backup'), 'quiet', busy || Boolean(inspect.busy) || Boolean(restoring))] },
        { id: 'settings-vault-restore', title: text('vaultRestoreAction', 'Restore'),
          detail: summary
            ? text('vaultSummary', 'Backup of {when}: {identities}, {documents}.').replace('{when}', when(summary.created_ms)).replace('{identities}', identities(summary.identities)).replace('{documents}', documents(summary.documents))
            : text('vaultRestoreKeeps', 'Your current library is kept as a library copy, and Papyrus restarts with the restored one.'),
          content: restoring ? ui.Signal.progress({ document: ui.document, value: restoring.value, max: restoring.max, label: restoring.label,
            attributes: { 'data-vault-restore-progress': '', 'data-phase': restoring.phase, 'aria-label': restoring.label } }) : undefined,
          trailing: [ui.Signal.button({ document: ui.document, text: text('vaultRestoreAction', 'Restore'), variant: 'secondary', leadingSymbol: 'replay', disabled: busy || !summary || Boolean(restoring), attributes: { 'data-dialog-action': 'vault-restore' } })] },
      ])]));
      detail = groups;
    } else if (page === 'store') {
      // REQ-PAP-415: one of four states; the refusal never shows as a code.
      const store = model.store || {};
      const view = store.view || null;
      const busy = Boolean(store.busy);
      const title = text('storeTitle', 'Papyrus Store');
      const storeRows = (items) => rows(items.filter(Boolean).map((item) => ({ composite: true, setting: true, ...item })));
      const fingerprintRow = (full) => view && view.fingerprint ? { id: 'settings-store-fingerprint', title: text('storeFingerprint', 'Your fingerprint'),
        content: ui.Signal.fingerprint({ document: ui.document, value: view.fingerprint, full, label: text('storeFingerprint', 'Your fingerprint'), attributes: { 'data-store-fingerprint': '' } }) } : null;
      if (!view) {
        detail = group(title, null, [ui.Signal.progress({ document: ui.document, label: text('storeLoading', 'Asking the Papyrus Store') })]);
      } else if (view.state === 'not_connected') {
        detail = group(title, text('storeIntro', 'The Papyrus Store holds documents people offer for others to use. Anyone can look and get documents without connecting. Connecting lets this identity offer documents once you are invited.'), [],
          [ui.action('store-connect', text('storeConnect', 'Connect'), 'primary', busy)], { 'data-store-state': 'not_connected' });
      } else if (view.state === 'not_invited') {
        detail = group(title, text('storeNotInvitedHelp', 'Offering documents in the Store is by invitation for now. Send your fingerprint to the person who invited you; once you are added, choose Try again.'),
          [storeRows([fingerprintRow(true)])],
          [ui.action('store-copy-fingerprint', text('storeCopy', 'Copy'), 'quiet', busy || !view.fingerprint), ui.action('store-connect', text('storeTryAgain', 'Try again'), 'primary', busy)], { 'data-store-state': 'not_invited' });
      } else if (view.state === 'connected') {
        const can = view.publisher && view.owner ? text('storeCanBoth', 'This identity can offer documents and review offered documents.')
          : view.publisher ? text('storeCanOffer', 'This identity can offer documents.')
          : view.owner ? text('storeCanReview', 'This identity reviews offered documents.')
          : text('storeCanNothing', 'This identity is connected but not invited to offer documents yet.');
        detail = group(title, null, [storeRows([
          { id: 'settings-store-connection', title: text('storeConnected', 'Connected to the Papyrus Store'), detail: can + ' ' + text('storeSameConnection', 'The same connection backs up to the Vault when the Vault is on.'),
            status: { text: text('storeConnectedStatus', 'Connected'), variant: 'success' }, trailing: [ui.action('store-disconnect', text('storeDisconnect', 'Disconnect'), 'danger-secondary', busy)] },
          fingerprintRow(false),
        ])], [], { 'data-store-state': 'connected' });
      } else {
        detail = group(title, text('storeUnreachableHelp', 'Papyrus cannot reach the Papyrus Store right now. Check that this computer is online, then try again.'), [],
          [ui.action('store-retry', text('storeTryAgain', 'Try again'), 'primary', busy)], { 'data-store-state': 'unreachable' });
      }
    } else if (page === 'tools') {
      const settings = model.tools && model.tools.library_search;
      const illSettings = (model.tools && model.tools.illustrations) || { enabled: null, provider: 'gemini' };
      const uploadSettings = (model.tools && model.tools.cloud_uploads) || { auto_approve: true };
      const illEffectiveEnabled = illSettings.enabled === null
        ? (illSettings.provider === 'local' || Boolean(model.geminiConfigured))
        : Boolean(illSettings.enabled);
      const disabled = Boolean(model.busy) || !settings;
      const scopeLabel = text('toolScope', 'Default search scope');
      const scopeField = ui.field(scopeLabel, settings ? settings.default_scope : 'active', text('toolScopeHelp', 'Current identity means the identity that owns the conversation. All identities searches your library across identities.'), {
          tagName: 'select', disabled: disabled || !settings.enabled,
          attributes: { id: 'settings-library-search-scope', 'data-dialog-action': 'set-library-scope' },
          content: [['active', text('toolScopeActive', 'Current identity')], ['all', text('toolScopeAll', 'All identities')]].map(([value, label]) => ui.Signal.node('option', { document: ui.document, text: label, attributes: { value } })),
        });
      const scopeSelect = scopeField.querySelector('select');
      root.PapyrusSelect.enhanceSelect(scopeSelect, { document: ui.document, Signal: ui.Signal });
      const scopeTrigger = scopeField.querySelector('.cselect-trigger');
      scopeTrigger.id = 'settings-library-search-scope-trigger';
      scopeTrigger.setAttribute('aria-label', scopeLabel);
      scopeField.querySelector('label').setAttribute('for', scopeTrigger.id);

      const localIllustrationsAvailable = !model.capabilities || !model.capabilities.local_illustrations || model.capabilities.local_illustrations.available !== false;
      const illustrationProviderOptions = [
        ['gemini', text('illustrationsProviderGemini', 'Google Gemini (Automatic)')],
        ...(localIllustrationsAvailable ? [['local', text('illustrationsProviderLocal', 'Local (FLUX.2 Klein 4B)')]] : []),
      ];
      const selectedIllustrationProvider = localIllustrationsAvailable
        ? (illSettings.provider || 'gemini')
        : 'gemini';
      const providerLabel = text('illustrationsProvider', 'Illustration model');
      const providerField = ui.field(providerLabel, selectedIllustrationProvider, text('illustrationsProviderHelp', 'Google Gemini picks its current image model automatically. Local FLUX.2 Klein 4B keeps illustration prompts on this computer.'), {
          tagName: 'select', disabled: disabled || !illEffectiveEnabled,
          attributes: { id: 'settings-illustrations-provider', 'data-dialog-action': 'set-illustrations-provider' },
          content: illustrationProviderOptions.map(([value, label]) => ui.Signal.node('option', { document: ui.document, text: label, attributes: { value } })),
        });
      const providerSelect = providerField.querySelector('select');
      root.PapyrusSelect.enhanceSelect(providerSelect, { document: ui.document, Signal: ui.Signal });
      const providerTrigger = providerField.querySelector('.cselect-trigger');
      providerTrigger.id = 'settings-illustrations-provider-trigger';
      providerTrigger.setAttribute('aria-label', providerLabel);
      providerField.querySelector('label').setAttribute('for', providerTrigger.id);

      pageLead = text('toolsHelp', 'Tools the AI may use in every conversation.');
      detail = [
        group(text('librarySearch', 'Document library search'), null, [rows([
          switchRow('settings-library-search-row', text('librarySearchEnabled', 'Enable library search'), text('librarySearchHelp', 'Let the AI find saved documents and read relevant passages. Applies to all conversations. Your request can specify a different scope.'), settings && settings.enabled, disabled,
            { id: 'settings-library-search-enabled', 'data-dialog-action': 'set-library-enabled' })]), scopeField]),
        group(text('illustrations', 'Document illustrations'), null, [rows([
          switchRow('settings-illustrations-row', text('illustrationsEnabled', 'Enable document illustrations'), text('illustrationsHelp', 'Let the AI create and revise illustrations directly inside your documents. Turns on with Google Gemini when a Gemini key is added; local writing sessions ask before sending to Google.'), illEffectiveEnabled, disabled,
            { id: 'settings-illustrations-enabled', 'data-dialog-action': 'set-illustrations-enabled' })]), providerField]),
        group(text('cloudUploads', 'File uploads to cloud models'), null, [rows([
          switchRow('settings-cloud-uploads-row', text('cloudUploadsAutoApprove', 'Auto-approve file uploads to cloud models'), text('cloudUploadsHelp', 'Automatically send attached files, document images, and document screenshots when a cloud model requests them. Turn this off to review and approve each upload before it is sent. Every upload is still recorded in the chat.'), uploadSettings.auto_approve !== false, disabled,
            { id: 'settings-cloud-uploads-auto-approve', 'data-dialog-action': 'set-cloud-uploads-auto-approve' })])]),
        !settings ? ui.Signal.node('p', { document: ui.document, text: text('toolsLoading', 'Loading tool settings…'), attributes: { role: 'status' } }) : null,
      ].filter(Boolean);
    } else if (page === 'usage') {
      const locale = model.locale || undefined;
      const fmtNum = (value) => Number(value || 0).toLocaleString(locale);
      const fmtCompact = (value) => {
        const n = Number(value || 0);
        if (n >= 1000000) return `${(n / 1000000).toFixed(1)}M`;
        if (n >= 1000) return `${(n / 1000).toFixed(1)}k`;
        return fmtNum(n);
      };
      const fmtDuration = (ms) => {
        const n = Number(ms || 0);
        return n >= 1000 ? `${(n / 1000).toFixed(1)} s` : `${fmtNum(n)} ms`;
      };
      const fmtTimestamp = (iso) => {
        if (!iso) return '—';
        const parsed = Date.parse(iso);
        if (Number.isNaN(parsed)) return String(iso);
        return new Date(parsed).toLocaleString(locale, { dateStyle: 'medium', timeStyle: 'short' });
      };
      const usage = model.usage || { scope: {}, summary: {}, input: null, thinking: null, cache: null, output: null, models: [], tools: [], code_mode_runs: [] };
      const summary = usage.summary || {
        model_calls: (usage.models || []).reduce((acc, m) => acc + Number(m.calls || 0), 0),
        tool_calls: (usage.tools || []).reduce((acc, t) => acc + Number(t.calls || 0), 0),
        code_mode_runs: (usage.code_mode_runs || []).length,
        code_mode_failed: (usage.code_mode_runs || []).filter((r) => r.outcome === 'failed').length,
      };
      const rowTotals = (row) => {
        let known = 0;
        let hasKnown = false;
        let hasPartial = false;
        for (const cat of [row && row.input, row && row.thinking, row && row.cache, row && row.output]) {
          if (!cat || cat.coverage === 'unavailable') {
            hasPartial = true;
          } else {
            hasKnown = true;
            known += Number(cat.known || 0);
            if (cat.coverage === 'partial') hasPartial = true;
          }
        }
        return { known, hasKnown, partial: hasKnown && hasPartial };
      };
      const formatCategory = (value, calls) => {
        if (!value || value.coverage === 'unavailable') return text('usageUnavailable', 'Unavailable');
        const known = fmtNum(value.known);
        const base = value.coverage === 'partial'
          ? text('usagePartial', '{value} (partial)').replace('{value}', known)
          : known;
        if (calls > 0) {
          const perCall = fmtNum(Math.round(Number(value.known || 0) / calls));
          return text('usageCategoryPerCall', '{total} · {rate} / call').replace('{total}', base).replace('{rate}', perCall);
        }
        return base;
      };
      const categoryFacts = (row, calls) => ui.facts([
        [text('usageInput', 'Input'), formatCategory(row && row.input, calls)],
        [text('usageThinking', 'Thinking'), formatCategory(row && row.thinking, calls)],
        [text('usageCache', 'Cache'), formatCategory(row && row.cache, calls)],
        [text('usageOutput', 'Output'), formatCategory(row && row.output, calls)],
      ], { density: 'compact' });
      const callsWord = (count) => (count === 1
        ? text('usageCallSingular', '{count} call')
        : text('usageCallPlural', '{count} calls')).replace('{count}', fmtNum(count));
      const scopeName = usage.scope && usage.scope.name ? usage.scope.name : text('usageScope', 'Selected identity');
      pageLead = text('usageHelp', 'Model calls, tools, and code mode scripts recorded in this identity.') + ' ' + text('usageScope', 'Selected identity') + ': ' + scopeName;

      const runs = Array.isArray(usage.code_mode_runs) ? usage.code_mode_runs : [];
      const inspectingRun = usage.inspectingRunId ? runs.find((run) => run.id === usage.inspectingRunId) : null;

      if (inspectingRun) {
        const back = ui.Signal.button({
          document: ui.document,
          variant: 'quiet',
          leadingSymbol: 'arrow_back',
          text: text('usageBack', 'Back to Usage'),
          attributes: { 'data-dialog-action': 'usage-back', 'data-usage-back': '' },
        });
        pageBack = ui.Signal.actionGroup({ document: ui.document, align: 'start', actions: [back], attributes: { 'data-settings-back': '' } });
        const failed = inspectingRun.outcome === 'failed';
        const outcomeLabel = failed
          ? text('usageOutcomeFailed', 'Failed') + (inspectingRun.failure_kind ? ` · ${inspectingRun.failure_kind}` : '')
          : text('usageOutcomeFinished', 'Finished');
        const editsValue = inspectingRun.edits_undone
          ? text('usageEditsReverted', '{count} (undone on failure)').replace('{count}', fmtNum(inspectingRun.edits))
          : fmtNum(inspectingRun.edits);
        const metaFacts = ui.facts([
          [text('usageDocLabel', 'Document'), inspectingRun.document_title || text('usageUntitledDoc', 'Untitled document')],
          [text('usageModelLabel', 'Model'), inspectingRun.model || text('usageModelUnattributed', 'Unattributed')],
          [text('usageStatusLabel', 'Status'), outcomeLabel],
          [text('usageWhenLabel', 'Recorded'), fmtTimestamp(inspectingRun.timestamp)],
          [text('usageDurationLabel', 'Duration'), fmtDuration(inspectingRun.duration_ms)],
          [text('usageNestedLabel', 'Nested tool calls'), fmtNum(inspectingRun.nested_count)],
          [text('usageEditsLabel', 'Document edits'), editsValue],
          [text('usageShieldLabel', 'Privacy Shield'), inspectingRun.privacy_shield ? text('usageShieldActive', 'Active') : text('usageShieldOff', 'Inactive')],
        ], { density: 'compact' });

        const summaryContent = [
          metaFacts,
          failed ? ui.notice(inspectingRun.error_message || text('usageFailedNotice', 'The script ended in an error.'), 'error') : null,
          inspectingRun.privacy_shield ? ui.notice(text('usageShieldNotice', 'Privacy Shield was active on this turn. Non-excluded external integrations were unavailable to the script, and script output was checked before reaching the model.'), 'info') : null,
          inspectingRun.script_truncated ? ui.notice(text('usageScriptTruncated', 'This script exceeded the 64 KiB storage limit; only the stored prefix is shown.'), 'caution') : null,
        ].filter(Boolean);

        const nestedRows = rows((inspectingRun.nested_calls || []).map((entry, idx) => {
          const st = String(entry.status || 'ok').toLowerCase();
          const variant = st === 'ok' ? 'success' : st === 'reverted' ? 'caution' : 'error';
          const statusLabel = st === 'ok' ? text('usageNestedOk', 'OK')
            : st === 'reverted' ? text('usageNestedReverted', 'Reverted')
              : text('usageNestedError', 'Error');
          return {
            id: `settings-usage-nested-${idx}`,
            title: `${entry.seq || idx + 1}. ${entry.tool}`,
            detail: entry.summary || '—',
            status: [{ text: statusLabel, variant }],
          };
        }), { title: text('usageNoNestedCalls', 'No nested tool calls recorded.') });

        const inspectorGroups = [
          group(inspectingRun.document_title || text('usageInspectorHeading', 'Code mode run'), null, summaryContent, [], { 'data-usage-inspector': inspectingRun.id }),
          group(
            text('usageScriptTitle', 'Python script'),
            null,
            ui.Signal.codeBlock({
              document: ui.document,
              code: inspectingRun.script || '',
              language: 'python',
              highlightLine: inspectingRun.error_line != null ? Number(inspectingRun.error_line) : null,
              label: text('usageScriptTitle', 'Python script'),
            }),
            [ui.action('usage-copy-script', text('usageCopyScript', 'Copy script'), 'secondary', false, { 'data-run-id': inspectingRun.id, 'data-copied-text': text('usageCopied', 'Copied to clipboard.') })],
          ),
          group(text('usageNestedTitle', 'Nested tool calls'), null, nestedRows),
        ];
        if (inspectingRun.printed) {
          inspectorGroups.push(group(
            text('usagePrintedTitle', 'Printed output'),
            null,
            ui.Signal.codeBlock({ document: ui.document, code: inspectingRun.printed, language: 'plain', label: text('usagePrintedTitle', 'Printed output') }),
          ));
        }
        if (inspectingRun.result_json || inspectingRun.error_text) {
          const hasResult = Boolean(inspectingRun.result_json);
          inspectorGroups.push(group(
            hasResult ? text('usageResultTitle', 'Returned value') : text('usageErrorOutputTitle', 'Error output'),
            null,
            ui.Signal.codeBlock({
              document: ui.document,
              code: hasResult ? inspectingRun.result_json : inspectingRun.error_text,
              language: hasResult ? 'json' : 'plain',
              label: hasResult ? text('usageResultTitle', 'Returned value') : text('usageErrorOutputTitle', 'Error output'),
            }),
            [ui.action('usage-copy-result', hasResult ? text('usageCopyResult', 'Copy result') : text('usageCopyError', 'Copy error'), 'secondary', false, { 'data-run-id': inspectingRun.id, 'data-copied-text': text('usageCopied', 'Copied to clipboard.') })],
          ));
        }
        detail = inspectorGroups;
      } else {
        const models = Array.isArray(usage.models) ? usage.models : [];
        const tools = Array.isArray(usage.tools) ? usage.tools : [];
        const overviewTotals = rowTotals(usage);
        const totalModelCalls = Number(summary.model_calls || 0);
        const avgPerCallValue = totalModelCalls > 0 && overviewTotals.hasKnown
          ? (overviewTotals.partial
            ? text('usagePerCallApprox', '~{rate} tok / call').replace('{rate}', fmtNum(Math.round(overviewTotals.known / totalModelCalls)))
            : text('usagePerCallRate', '{rate} tok / call').replace('{rate}', fmtNum(Math.round(overviewTotals.known / totalModelCalls))))
          : text('usageUnavailable', 'Unavailable');
        const runsSummaryValue = Number(summary.code_mode_failed || 0) > 0
          ? text('usageCodeModeRunsWithFailed', '{runs} ({failed} failed)').replace('{runs}', fmtNum(summary.code_mode_runs)).replace('{failed}', fmtNum(summary.code_mode_failed))
          : fmtNum(summary.code_mode_runs);

        const overviewFacts = ui.facts([
          [text('usageModelCallsLabel', 'Model calls'), fmtNum(totalModelCalls)],
          [text('usageAvgPerCallLabel', 'Average / call'), avgPerCallValue],
          [text('usageToolCallsLabel', 'Tool calls'), fmtNum(summary.tool_calls)],
          [text('usageCodeModeRunsLabel', 'Code mode runs'), runsSummaryValue],
        ], { density: 'compact' });

        const tokenMixBar = overviewTotals.known > 0 ? ui.Signal.statBar({
          document: ui.document,
          title: text('usageTokenMix', 'Token mix'),
          meta: totalModelCalls > 0
            ? text('usageAcrossCalls', '{tokens} across {calls}').replace('{tokens}', fmtCompact(overviewTotals.known)).replace('{calls}', callsWord(totalModelCalls))
            : fmtCompact(overviewTotals.known),
          label: text('usageTokenMix', 'Token mix'),
          segments: [
            { label: text('usageInput', 'Input'), value: usage.input && usage.input.coverage !== 'unavailable' ? usage.input.known : 0, tone: 'input', valueText: usage.input && usage.input.coverage !== 'unavailable' ? fmtCompact(usage.input.known) : text('usageUnavailable', 'Unavailable') },
            { label: text('usageThinking', 'Thinking'), value: usage.thinking && usage.thinking.coverage !== 'unavailable' ? usage.thinking.known : 0, tone: 'thinking', valueText: usage.thinking && usage.thinking.coverage !== 'unavailable' ? fmtCompact(usage.thinking.known) : text('usageUnavailable', 'Unavailable') },
            { label: text('usageCache', 'Cache'), value: usage.cache && usage.cache.coverage !== 'unavailable' ? usage.cache.known : 0, tone: 'cache', valueText: usage.cache && usage.cache.coverage !== 'unavailable' ? fmtCompact(usage.cache.known) : text('usageUnavailable', 'Unavailable') },
            { label: text('usageOutput', 'Output'), value: usage.output && usage.output.coverage !== 'unavailable' ? usage.output.known : 0, tone: 'output', valueText: usage.output && usage.output.coverage !== 'unavailable' ? fmtCompact(usage.output.known) : text('usageUnavailable', 'Unavailable') },
          ],
        }) : null;

        const modelLabelFor = (entry) => entry.id === 'unattributed'
          ? text('usageModelUnattributed', 'Unattributed')
          : (entry.model && entry.provider ? `${entry.provider} · ${entry.model}` : (entry.provider || entry.id));

        const modelShareBar = totalModelCalls > 0 && models.length > 0 ? (() => {
          const top = models.slice(0, 4);
          const restCalls = models.slice(4).reduce((acc, m) => acc + Number(m.calls || 0), 0);
          const segments = top.map((m, idx) => ({
            label: modelLabelFor(m),
            value: Number(m.calls || 0),
            tone: `model-${idx}`,
            valueText: callsWord(m.calls),
          }));
          if (restCalls > 0) {
            segments.push({ label: text('usageOtherModels', 'Other'), value: restCalls, tone: 'model-4', valueText: callsWord(restCalls) });
          }
          return ui.Signal.statBar({
            document: ui.document,
            title: text('usageModelShare', 'Call share by model'),
            meta: callsWord(totalModelCalls),
            label: text('usageModelShare', 'Call share by model'),
            segments,
          });
        })() : null;

        const maxModelTokens = Math.max(1, ...models.map((m) => rowTotals(m).known));
        const modelRows = rows(models.map((entry) => {
          const totals = rowTotals(entry);
          const rateBadge = entry.calls > 0 && totals.hasKnown
            ? (totals.partial
              ? text('usagePerCallApprox', '~{rate} tok / call').replace('{rate}', fmtNum(Math.round(totals.known / entry.calls)))
              : text('usagePerCallRate', '{rate} tok / call').replace('{rate}', fmtNum(Math.round(totals.known / entry.calls))))
            : null;
          const modelBar = totals.known > 0 ? ui.Signal.statBar({
            document: ui.document,
            compact: true,
            showLegend: false,
            scaleTotal: maxModelTokens,
            label: text('usageModelTokenBreakdown', '{model} token breakdown').replace('{model}', modelLabelFor(entry)),
            segments: [
              { label: text('usageInput', 'Input'), value: entry.input && entry.input.coverage !== 'unavailable' ? entry.input.known : 0, tone: 'input', valueText: fmtNum(entry.input?.known || 0) },
              { label: text('usageThinking', 'Thinking'), value: entry.thinking && entry.thinking.coverage !== 'unavailable' ? entry.thinking.known : 0, tone: 'thinking', valueText: fmtNum(entry.thinking?.known || 0) },
              { label: text('usageCache', 'Cache'), value: entry.cache && entry.cache.coverage !== 'unavailable' ? entry.cache.known : 0, tone: 'cache', valueText: fmtNum(entry.cache?.known || 0) },
              { label: text('usageOutput', 'Output'), value: entry.output && entry.output.coverage !== 'unavailable' ? entry.output.known : 0, tone: 'output', valueText: fmtNum(entry.output?.known || 0) },
            ],
          }) : null;
          return {
            id: `settings-usage-model-${entry.id}`,
            title: modelLabelFor(entry),
            detail: entry.id === 'unattributed'
              ? text('usageModelUnattributedHelp', 'Earlier turns recorded without model attribution.')
              : (entry.provider || undefined),
            status: [
              { text: callsWord(entry.calls), variant: 'outline' },
              rateBadge ? { text: rateBadge, variant: 'info' } : null,
            ].filter(Boolean),
            content: [modelBar, categoryFacts(entry, entry.calls)].filter(Boolean),
          };
        }), { title: text('usageModelsEmpty', 'No model calls recorded in this identity yet.') });

        const maxToolCalls = Math.max(1, ...tools.map((t) => Number(t.calls || 0)));
        const toolRows = rows(tools.map((tool) => {
          const isCodeMode = tool.name === 'run_script';
          const friendly = (usage.toolLabels && usage.toolLabels[tool.name]) || (isCodeMode ? text('usageCodeModeTool', 'Code mode') : tool.name);
          const segments = isCodeMode
            ? [
                { label: text('usageOutcomeFinished', 'Finished'), value: Math.max(0, Number(tool.calls || 0) - Number(tool.failed || 0)), tone: 'code-mode', valueText: fmtNum(Math.max(0, Number(tool.calls || 0) - Number(tool.failed || 0))) },
                ...(Number(tool.failed || 0) > 0 ? [{ label: text('usageOutcomeFailed', 'Failed'), value: Number(tool.failed), tone: 'failed', valueText: fmtNum(tool.failed) }] : []),
              ]
            : [
                { label: text('usageViaCodeMode', 'Via code mode'), value: Number(tool.via_code_mode || 0), tone: 'code-mode', valueText: fmtNum(tool.via_code_mode || 0) },
                { label: text('usageDirectCalls', 'Direct'), value: Number(tool.direct || 0), tone: 'direct', valueText: fmtNum(tool.direct || 0) },
                ...(Number(tool.failed || 0) > 0 ? [{ label: text('usageOutcomeFailed', 'Failed'), value: Number(tool.failed), tone: 'failed', valueText: fmtNum(tool.failed) }] : []),
              ];
          const toolBar = ui.Signal.statBar({
            document: ui.document,
            compact: true,
            scaleTotal: maxToolCalls,
            label: text('usageToolCallsBreakdown', '{tool} calls breakdown').replace('{tool}', friendly),
            segments: segments.filter((seg) => seg.value > 0 || (isCodeMode && seg.tone === 'code-mode') || (!isCodeMode && seg.tone !== 'failed')),
          });
          const detailParts = [ui.Signal.node('code', { document: ui.document, text: tool.name })];
          if (isCodeMode && Number(tool.nested_calls || 0) > 0) {
            detailParts.push(document.createTextNode(` · ${text('usageNestedCountLabel', '{count} nested tool calls').replace('{count}', fmtNum(tool.nested_calls))}`));
          }
          const detailNode = ui.Signal.node('span', { document: ui.document, content: detailParts });
          const failedBadge = Number(tool.failed || 0) > 0
            ? { text: text('usageFailedCountBadge', '{count} failed').replace('{count}', fmtNum(tool.failed)), variant: 'error' }
            : null;
          return {
            id: `settings-usage-tool-${tool.name}`,
            title: friendly,
            detail: detailNode,
            status: [{ text: callsWord(tool.calls), variant: 'outline' }, failedBadge].filter(Boolean),
            content: [toolBar],
          };
        }), { title: text('usageToolsEmpty', 'No tool calls recorded in this identity yet.') });

        const filterQuery = String(usage.query || '').trim().toLowerCase();
        const filteredRuns = filterQuery
          ? runs.filter((run) => [
              run.document_title,
              run.model,
              run.outcome,
              run.failure_kind,
              run.error_message,
              run.script,
              ...(run.nested_calls || []).map((n) => n.tool),
            ].some((part) => part && String(part).toLowerCase().includes(filterQuery)))
          : runs;
        const filterField = ui.field(text('usageFilterScripts', 'Filter scripts'), usage.query || '', null, {
          type: 'text',
          autocomplete: 'off',
          attributes: { id: 'settings-usage-filter', 'data-dialog-action': 'usage-filter-scripts', 'data-usage-filter-scripts': '', spellcheck: 'false' },
        });
        const runRows = rows(filteredRuns.map((run) => {
          const failed = run.outcome === 'failed';
          const outcomeLabel = failed ? text('usageOutcomeFailed', 'Failed') : text('usageOutcomeFinished', 'Finished');
          const editsSummary = run.edits_undone
            ? text('usageEditsUndoneShort', '{count} edits undone').replace('{count}', fmtNum(run.edits))
            : text('usageEditsShort', '{count} edits').replace('{count}', fmtNum(run.edits));
          const summaryLine = [
            fmtTimestamp(run.timestamp),
            run.model || text('usageModelUnattributed', 'Unattributed'),
            text('usageNestedShort', '{count} tool calls').replace('{count}', fmtNum(run.nested_count)),
            editsSummary,
            fmtDuration(run.duration_ms),
          ].join(' · ');
          return {
            id: `settings-usage-run-${run.id}`,
            title: run.document_title || text('usageUntitledDoc', 'Untitled document'),
            detail: summaryLine,
            status: [
              { text: outcomeLabel, variant: failed ? 'error' : 'success' },
              run.privacy_shield ? { text: text('usagePrivacyShield', 'Privacy Shield'), variant: 'info' } : null,
            ].filter(Boolean),
            trailing: [ui.action('usage-inspect-run', text('usageInspectCode', 'Inspect code'), 'secondary', false, { 'data-run-id': run.id })],
          };
        }), {
          title: runs.length === 0
            ? text('usageCodeModeEmpty', 'No code mode runs recorded in this identity yet.')
            : text('usageCodeModeFilterEmpty', 'No recorded script matches your filter.'),
        });

        detail = [
          group(text('usageOverview', 'Overview'), null, [overviewFacts, tokenMixBar, modelShareBar, categoryFacts(usage, totalModelCalls)].filter(Boolean)),
          group(text('usageModelsHeading', 'Model calls'), null, modelRows),
          group(text('usageToolsHeading', 'Tools'), null, toolRows),
          group(text('usageCodeModeHeading', 'Code mode history'), null, [runs.length > 0 ? filterField : null, runRows].filter(Boolean)),
        ];
      }
    } else if (page === 'appearance') {
      pageLead = text('appearanceHelp', 'How Papyrus looks on this computer.');
      const customData = model.customThemes || null;
      const activeCustomId = customData ? customData.activeId : null;
      const swatchStrip = tokens => {
        if (!tokens) return null;
        return ui.Signal.node('span', {
          document: ui.document,
          className: 'custom-theme-swatches',
          content: [tokens.workspace, tokens.panel, tokens.accent, tokens.ink].filter(Boolean).map(color =>
            ui.Signal.node('span', { document: ui.document, className: 'custom-theme-swatch', attributes: { style: 'background:' + color } })),
        });
      };
      const modeContent = model.appearanceOptions
        ? rows(model.appearanceOptions.map(option => ({ ...option, selected: option.id === model.appearance, interactive: true, attributes: { 'data-dialog-action': 'set-appearance', 'data-appearance': option.id } })))
        : null;
      const ed = customData ? (customData.editor || null) : null;
      if (ed) {
        pageLead = ed.editingId
          ? text('customThemesStudioLeadEdit', 'Fine-tune colors directly or ask AI to refine them. Changes preview live.')
          : text('customThemesStudioLeadNew', 'Pick colors directly or describe what you have in mind. Changes preview live.');
        const edBusy = Boolean(model.busy || ed.busyPhase);
        const studioMode = ed.editMode === 'dark' ? 'dark' : 'light';
        const draft = ed.draft || null;
        const modeTokens = draft ? (draft[studioMode] || draft.light) : null;
        const contrast = ed.contrast || { issues: [] };
        const issues = Array.isArray(contrast.issues) ? contrast.issues : [];
        const hasIssues = issues.length > 0;
        const roleLabels = {
          workspace: text('customThemesRoleWorkspace', 'Workspace'),
          panel: text('customThemesRolePanel', 'Panel'),
          raised: text('customThemesRoleRaised', 'Raised surface'),
          recessed: text('customThemesRoleRecessed', 'Recessed'),
          ink: text('customThemesRoleInk', 'Primary text'),
          secondary: text('customThemesRoleSecondary', 'Secondary text'),
          muted: text('customThemesRoleMuted', 'Muted text'),
          accent: text('customThemesRoleAccent', 'Accent'),
          on_accent: text('customThemesRoleOnAccent', 'On accent'),
          line: text('customThemesRoleLine', 'Border & hairline'),
          info: text('customThemesRoleInfo', 'Info'),
          live: text('customThemesRoleLive', 'Live'),
          caution: text('customThemesRoleCaution', 'Caution'),
          success: text('customThemesRoleSuccess', 'Success'),
        };
        const buildColorPickers = (roles) => roles.map(role => {
          const picker = ui.Signal.colorPicker({
            document: ui.document,
            label: roleLabels[role] || role,
            value: (modeTokens && modeTokens[role]) || '#165fa8',
            disabled: edBusy || !modeTokens,
            attributes: {
              id: 'settings-custom-theme-color-' + role,
              'data-studio-role': role,
              'data-studio-mode': studioMode,
            },
            onChange: (hex) => {
              const win = ui.document.defaultView;
              const Ev = (win && typeof win.CustomEvent === 'function')
                ? win.CustomEvent
                : (typeof CustomEvent === 'function' ? CustomEvent : null);
              if (Ev && typeof picker.dispatchEvent === 'function') {
                picker.dispatchEvent(new Ev('papyrus-color-change', {
                  bubbles: true,
                  detail: { mode: studioMode, role, hex },
                }));
              }
            },
          });
          return picker;
        });
        const buildRoleGroup = (titleText, roles) => ui.Signal.node('div', {
          document: ui.document,
          className: 'appearance-studio__role-group',
          content: [
            ui.Signal.node('h4', { document: ui.document, className: 'appearance-studio__role-title', text: titleText }),
            ui.Signal.node('div', {
              document: ui.document,
              className: 'appearance-studio__grid',
              content: buildColorPickers(roles),
            }),
          ],
        });
        const studioTitle = ed.editingId
          ? text('customThemesStudioEditHeading', 'Edit: {name}').replace('{name}', ed.name || draft?.name || text('customThemesUntitled', 'Custom scheme'))
          : text('customThemesStudioNewHeading', 'New custom color scheme');
        const aiActionLabel = (ed.editingId || ed.hasGenerated)
          ? text('customThemesRefineAction', 'Refine with AI')
          : text('customThemesGenerateAction', 'Generate with AI');
        const aiPlaceholder = (ed.editingId || ed.hasGenerated)
          ? text('customThemesRefinePlaceholder', 'Make the dark surfaces slightly warmer and keep text crisp')
          : text('customThemesPromptPlaceholder', 'Warm twilight library with slate panels and soft amber highlights');

        const studioNodes = [
          ui.Signal.node('div', {
            document: ui.document,
            className: 'appearance-studio__header',
            content: [
              ui.Signal.badge({ document: ui.document, text: text('customThemesPreviewing', 'Previewing'), variant: 'live' }),
            ],
          }),
          ui.field(text('customThemesNameLabel', 'Scheme name'), ed.name != null ? ed.name : (draft ? draft.name : ''), null, {
            type: 'text',
            disabled: edBusy,
            placeholder: text('customThemesNamePlaceholder', 'Winter dusk'),
            attributes: { id: 'settings-custom-theme-name', 'data-dialog-action': 'update-custom-theme-field', 'data-custom-theme-field': 'name' },
          }),
          ui.Signal.node('div', {
            document: ui.document,
            className: 'appearance-studio__role-group',
            content: [
              ui.Signal.node('h4', { document: ui.document, className: 'appearance-studio__role-title', text: text('customThemesAiTitle', 'AI palette assistant') }),
              ui.field(
                text('customThemesPromptLabel', 'Describe your color scheme'),
                ed.prompt || '',
                null,
                {
                  tagName: 'textarea',
                  rows: 3,
                  disabled: edBusy,
                  placeholder: aiPlaceholder,
                  attributes: { id: 'settings-custom-theme-prompt', 'data-dialog-action': 'update-custom-theme-field', 'data-custom-theme-field': 'prompt' },
                },
              ),
              ed.busyPhase === 'generating' ? ui.Signal.progress({
                document: ui.document,
                label: text('customThemesGeneratingProgress', 'Designing your color scheme…'),
                variant: 'live',
                attributes: { 'data-custom-theme-progress': 'generating' },
              }) : null,
              ui.Signal.actionGroup({
                document: ui.document,
                actions: [
                  ui.action('generate-custom-theme', aiActionLabel, 'secondary', edBusy, { id: 'settings-custom-theme-generate' }),
                ],
              }),
            ].filter(Boolean),
          }),
          ui.Signal.node('div', {
            document: ui.document,
            className: 'appearance-studio__mode-row',
            content: [
              ui.Signal.actionGroup({
                document: ui.document,
                actions: [
                  ui.action(
                    'studio-set-mode',
                    text('customThemesLightLabel', 'Light'),
                    studioMode === 'light' ? 'primary' : 'secondary',
                    edBusy,
                    { id: 'settings-custom-theme-mode-light', 'data-studio-mode': 'light', 'aria-pressed': String(studioMode === 'light') },
                  ),
                  ui.action(
                    'studio-set-mode',
                    text('customThemesDarkLabel', 'Dark'),
                    studioMode === 'dark' ? 'primary' : 'secondary',
                    edBusy,
                    { id: 'settings-custom-theme-mode-dark', 'data-studio-mode': 'dark', 'aria-pressed': String(studioMode === 'dark') },
                  ),
                ],
              }),
              ui.Signal.node('div', {
                document: ui.document,
                className: 'appearance-studio__readability',
                content: [
                  ui.Signal.badge({
                    document: ui.document,
                    text: hasIssues
                      ? text('customThemesReadabilityIssues', '{count} contrast issue(s)').replace('{count}', String(issues.length))
                      : text('customThemesReadable', 'Readable'),
                    variant: hasIssues ? 'caution' : 'success',
                    attributes: { 'data-custom-theme-readability': hasIssues ? 'warn' : 'ok' },
                  }),
                  ui.action(
                    'repair-custom-theme-contrast',
                    text('customThemesFixReadability', 'Fix readability'),
                    'secondary',
                    edBusy,
                    {
                      id: 'settings-custom-theme-fix-contrast',
                      'data-studio-contrast-fix': '',
                      ...(hasIssues ? {} : { hidden: '' }),
                    },
                  ),
                ],
              }),
            ],
          }),
          modeTokens ? buildRoleGroup(text('customThemesGroupSurfaces', 'Surfaces'), ['workspace', 'panel', 'raised', 'recessed']) : null,
          modeTokens ? buildRoleGroup(text('customThemesGroupText', 'Text'), ['ink', 'secondary', 'muted']) : null,
          modeTokens ? buildRoleGroup(text('customThemesGroupAccent', 'Accent'), ['accent', 'on_accent']) : null,
          modeTokens ? ui.Signal.actionGroup({
            document: ui.document,
            actions: [
              ui.action('studio-toggle-more-colors', text('customThemesMoreColors', 'More colors'), 'quiet', edBusy, {
                id: 'settings-custom-theme-more-colors',
                'aria-expanded': String(Boolean(ed.showMoreColors)),
                'data-studio-more-colors': '',
              }),
            ],
          }) : null,
          (modeTokens && ed.showMoreColors) ? buildRoleGroup(text('customThemesMoreColors', 'More colors'), ['line', 'info', 'live', 'caution', 'success']) : null,
          ui.Signal.node('div', {
            document: ui.document,
            className: 'appearance-studio__footer',
            content: [
              ui.action('cancel-custom-theme-editor', text('customThemesCancel', 'Cancel'), 'quiet', edBusy, { id: 'settings-custom-theme-discard' }),
              ui.action('save-custom-theme', text('customThemesSave', 'Save & Apply'), 'primary', edBusy || !draft, { id: 'settings-custom-theme-save' }),
            ],
          }),
        ].filter(Boolean);

        detail = [
          group(
            studioTitle,
            null,
            [ui.Signal.node('div', { document: ui.document, className: 'appearance-studio', content: studioNodes })],
            [],
            { 'data-custom-theme-editor': '' },
          ),
        ];
      } else {
        let customGroup = null;
        let workspaceBgGroup = null;
        if (customData) {
          const busyOverview = Boolean(model.busy);
          const savedRows = rows((customData.themes || []).map(theme => ({
            id: 'settings-custom-theme-' + theme.id,
            title: theme.name,
            detail: theme.description || null,
            leading: swatchStrip(theme.light),
            selected: theme.id === activeCustomId,
            interactive: true,
            attributes: { id: 'settings-custom-theme-' + theme.id, 'data-dialog-action': 'select-custom-theme', 'data-custom-theme-id': theme.id },
            itemTrailing: ui.Signal.actionGroup({
              document: ui.document,
              actions: [
                ui.Signal.iconButton({
                  document: ui.document,
                  symbol: 'edit',
                  label: text('customThemesEdit', 'Edit') + ' ' + theme.name,
                  variant: 'quiet',
                  tooltip: true,
                  disabled: busyOverview,
                  attributes: { id: 'settings-custom-theme-edit-' + theme.id, 'data-dialog-action': 'edit-custom-theme', 'data-custom-theme-id': theme.id },
                }),
                ui.Signal.iconButton({
                  document: ui.document,
                  symbol: 'delete',
                  label: text('customThemesDelete', 'Delete') + ' ' + theme.name,
                  variant: 'quiet',
                  tooltip: true,
                  disabled: busyOverview,
                  attributes: { id: 'settings-custom-theme-delete-' + theme.id, 'data-dialog-action': 'delete-custom-theme', 'data-custom-theme-id': theme.id },
                }),
              ],
            }),
          })), { title: text('customThemesEmpty', 'No custom color schemes yet.') });

          customGroup = group(
            text('customThemesGroup', 'Custom color schemes'),
            text('customThemesHelp', 'Pick your own colors or generate a light and dark scheme from a description. Your documents keep their own colors.'),
            [savedRows],
            [ui.action('open-custom-theme-creator', text('customThemesCreate', 'Create custom scheme'), 'secondary', busyOverview, { id: 'settings-custom-theme-create' })],
            { 'data-settings-custom-themes': '' },
          );

          const bg = customData.workspaceBackground || null;
          if (bg) {
            const bgBusy = Boolean(model.busy || bg.busyPhase);
            const bgProgressLabel = bg.busyPhase === 'uploading_bg'
              ? text('customThemesUploadingBgProgress', 'Uploading background image…')
              : text('customThemesGeneratingBgProgress', 'Generating background image…');
            const bgActions = bg.consentPrompt ? [] : [
              ui.action('generate-workspace-background', text('customThemesGenerateBg', 'Generate with AI'), 'secondary', bgBusy, { id: 'settings-workspace-bg-generate' }),
              ui.action('upload-workspace-background', text('customThemesUploadBg', 'Upload image'), 'secondary', bgBusy, { id: 'settings-workspace-bg-upload' }),
              bg.hasBackground ? ui.action('remove-workspace-background', text('customThemesRemoveBg', 'Remove background'), 'quiet', bgBusy, { id: 'settings-workspace-bg-remove' }) : null,
            ].filter(Boolean);
            const bgContent = [
              ui.Signal.node('div', {
                document: ui.document,
                className: 'workspace-backdrop-card',
                content: [
                  (bg.hasBackground && bg.previewUrl) ? ui.Signal.node('img', {
                    document: ui.document,
                    className: 'workspace-backdrop-card__preview',
                    attributes: { src: bg.previewUrl, alt: text('customThemesBgPreviewAlt', 'Workspace background preview'), 'data-workspace-bg-preview': '' },
                  }) : null,
                  ui.field(text('customThemesBackgroundPromptLabel', 'Background image description'), bg.prompt || '', null, {
                    tagName: 'textarea',
                    rows: 2,
                    disabled: bgBusy,
                    placeholder: text('customThemesBackgroundPromptPlaceholder', 'Soft misty pine forest silhouette at dusk'),
                    attributes: { id: 'settings-workspace-bg-prompt', 'data-dialog-action': 'update-custom-theme-field', 'data-custom-theme-field': 'backgroundPrompt' },
                  }),
                  bg.busyPhase ? ui.Signal.progress({
                    document: ui.document,
                    label: bgProgressLabel,
                    variant: 'live',
                    attributes: { 'data-workspace-bg-progress': bg.busyPhase },
                  }) : null,
                  bg.consentPrompt ? ui.notice({
                    id: 'settings-workspace-bg-consent',
                    title: text('customThemesConsentTitle', 'Confirm sending to Google Gemini'),
                    detail: text('customThemesConsentBody', 'Your writing model runs locally on this computer. Allow sending this background description to Google Gemini once?'),
                    status: { text: 'Gemini', variant: 'caution' },
                    actions: [
                      ui.action('approve-workspace-bg-consent', text('customThemesConsentAllow', 'Allow once'), 'primary', bgBusy, { id: 'settings-workspace-bg-consent-allow' }),
                      ui.action('cancel-workspace-bg-consent', text('customThemesConsentCancel', 'Cancel'), 'quiet', bgBusy, { id: 'settings-workspace-bg-consent-cancel' }),
                    ],
                  }) : null,
                ].filter(Boolean),
              }),
            ];
            workspaceBgGroup = group(
              text('workspaceBackgroundGroup', 'Workspace background'),
              text('workspaceBackgroundHelp', 'Works with both built-in and custom color schemes until you remove it.'),
              bgContent,
              bgActions,
              { 'data-settings-workspace-background': '' },
            );
          }
        }
        detail = [
          group(text('appearanceMode', 'Light and dark'), model.appearanceOptions ? null : (model.modeLabel || text('modeHelp', 'Switch the interface between light and dark.')), modeContent, model.appearanceOptions ? [] : [ui.action('toggle-mode', text('toggleMode', 'Switch light / dark'))]),
          // REQ-PAP-280/359 / UT-PAP-507: Color scheme uses the canonical
          // selectable records, independent of the light/dark preference.
          model.paletteOptions ? group(text('libraryPalette', 'Color scheme'), null, rows(model.paletteOptions.map(option => ({ ...option, selected: !activeCustomId && option.id === model.palette, interactive: true,
            attributes: { 'data-dialog-action': 'set-library-palette', 'data-library-palette': option.id } })))) : null,
          customGroup,
          workspaceBgGroup,
        // REQ-PAP-388 / DET-PAP-385 (issue #1485): consent to web fonts in documents.
        model.webFonts ? group(text('webFontsGroup', 'Web fonts in documents'), text('webFontsHelp', 'Fonts a document links to are loaded from the web only with your consent, then kept on this computer.'), rows([
          switchRow('settings-web-fonts-always-row', text('webFontsAlways', 'Always allow web fonts in documents'), null, model.webFonts.always, model.busy,
            { id: 'settings-web-fonts-always', 'data-dialog-action': 'set-web-fonts-always' }),
          // One source per row; Forget is the row's inline Icon button.
          ...(model.webFonts.sources || []).map(source => ({ id: 'settings-web-font-' + source, title: source,
            control: ui.Signal.iconButton({ document: ui.document, symbol: 'delete', label: text('webFontsForget', 'Forget') + ' ' + source, variant: 'quiet', tooltip: true, disabled: Boolean(model.busy),
              attributes: { id: 'settings-web-font-forget-' + source, 'data-dialog-action': 'forget-web-font-source', 'data-web-font-source': source } }) })),
        ]), [], { 'data-settings-web-fonts': '' }) : null,
      ].filter(Boolean);
      }
    } else if (page === 'licenses') {
      // REQ-PAP-280 / UT-PAP-854 (issue #1395): Papyrus's own license, what it is built on and
      // the libraries it contains, from the generated notices. A license text opens in place.
      const data = model.licenses || {};
      const shown = Number.isInteger(data.shown) && data.shown > 0 ? data.shown : 50;
      const query = String(data.query || '').trim().toLowerCase();
      const viewing = data.viewing && data.texts && typeof data.texts[data.viewing] === 'string' ? data.viewing : null;
      const entries = [data.papyrus, ...(data.components || [])].filter(Boolean);
      const viewAction = (entry, id) => ui.action('view-license', text('licensesView', 'View license'), 'secondary', false, { 'data-license-key': entry.textKey, 'data-license-id': id });
      const projectAction = (entry, id) => entry.url ? ui.action('open-license-project', text('licensesProject', 'Project website'), 'secondary', false, { 'data-license-id': id }) : null;
      // A short license is a Badge; a long expression (some libraries combine several) wraps as text.
      const badged = license => String(license).length <= 24;
      const noticeRecord = (entry, id) => ({ id: 'settings-license-' + id, title: entry.name, setting: true, detail: badged(entry.license) ? entry.purpose : entry.purpose + ' ' + entry.license, status: badged(entry.license) ? entry.license : null,
        trailing: [viewAction(entry, id), projectAction(entry, id)].filter(Boolean), attributes: { 'data-dialog-record': 'license', 'data-license-id': id } });
      if (viewing) {
        const owner = entries.find(entry => entry.textKey === viewing);
        const back = ui.Signal.button({ document: ui.document, variant: 'quiet', leadingSymbol: 'arrow_back', text: text('licensesBack', 'Back to open-source licenses'),
          attributes: { 'data-dialog-action': 'license-back', 'data-license-back': '' } });
        pageLead = text('licensesLead', 'Papyrus is built on open-source software. Here is what it uses and under which license.');
        pageBack = ui.Signal.actionGroup({ document: ui.document, align: 'start', actions: [back], attributes: { 'data-settings-back': '' } });
        detail = group(owner ? owner.name + ' · ' + owner.license : viewing, null,
          ui.field(text('licensesText', 'License text'), data.texts[viewing], null, { tagName: 'textarea', rows: 24, attributes: { readonly: '', spellcheck: 'false', 'data-license-text': '', id: 'settings-license-text' } }));
      } else if (!data.loaded) {
        pageLead = text('licensesLead', 'Papyrus is built on open-source software. Here is what it uses and under which license.');
        detail = ui.Signal.node('p', { document: ui.document, text: data.error ? text('licensesFailed', 'The list could not be loaded.') : text('toolsLoading', 'Loading settings…'), attributes: { role: 'status', 'data-license-status': data.error ? 'error' : 'loading' } });
      } else {
        pageLead = text('licensesLead', 'Papyrus is built on open-source software. Here is what it uses and under which license.');
        const libraries = data.libraries || [];
        const matches = query ? libraries.filter(library => library.name.toLowerCase().includes(query) || String(library.license).toLowerCase().includes(query)) : libraries;
        const visible = matches.slice(0, shown);
        const search = ui.field(text('licensesSearch', 'Search libraries'), data.query || '', null,
          { type: 'text', autocomplete: 'off', attributes: { id: 'settings-license-search', 'data-dialog-action': 'search-licenses', 'data-license-search': '', spellcheck: 'false' } });
        const libraryRows = rows(visible.map((library, index) => ({ id: 'settings-library-' + index, title: library.name, detail: badged(library.license) ? library.version : library.version + ' · ' + library.license, status: badged(library.license) ? library.license : null,
          attributes: { 'data-dialog-record': 'library' } })), { title: text('licensesNone', 'No library matches.') });
        detail = [
          group('Papyrus', null, rows([noticeRecord(data.papyrus, 'papyrus')])),
          group(text('licensesBuiltOn', 'Built on'), null, rows((data.components || []).map(entry => noticeRecord(entry, entry.id)))),
          group(text('licensesLibraries', 'Libraries'), text('licensesLibrariesHelp', '{count} libraries are included in this version of Papyrus.').replace('{count}', String(libraries.length)),
            [search, libraryRows], matches.length > visible.length ? [ui.action('show-more-licenses', text('licensesMore', 'Show more'))] : [],
            { 'data-license-matches': String(matches.length), 'data-license-shown': String(visible.length) }),
        ];
      }
    } else if (page === 'language') {
      pageLead = text('languageHelp', 'The language of menus, buttons and messages. Your documents keep their own language.');
      detail = group(text('languageChoice', 'Interface language'), null, rows((model.languages || []).map(language => ({ id: language.tag, title: language.name, leading: language.flagSrc ? ui.Signal.node('img', { document: ui.document, className: 'cselect-flag', attributes: { src: language.flagSrc, alt: '', width: '20', height: '15' } }) : null, selected: language.tag === model.locale, interactive: true, attributes: { 'data-dialog-action': 'set-language', 'data-locale': language.tag } }))));
    } else {
      pageLead = text('introHelp', 'Replay the guided introduction to Papyrus.');
      detail = [ui.Signal.actionGroup({ document: ui.document, actions: [ui.action('open-introduction', text('replayIntro', 'Replay introduction'))] }),
        // REQ-PAP-391 / DET-PAP-391 (issue #1531): reopen What's new where this version has release notes.
        model.whatsNewAvailable === false ? null : group(text('whatsNew', 'What\'s new'), text('whatsNewHelp', 'See what changed in recent versions of Papyrus.'), null,
          [ui.action('open-whats-new', text('whatsNewShow', 'Show what\'s new'))], { 'data-settings-whats-new': '' })].filter(Boolean);
    }
    const scopeBadge = ui.badge(scopeLabels[selectedPage.scope], 'outline');
    scopeBadge.setAttribute('data-settings-scope', selectedPage.scope);
    const detailItems = Array.isArray(detail) ? detail : [detail];
    // REQ-PAP-368 / DET-PAP-363 (issue #1191): as a workspace, a narrow window
    // shows the page list or one page; Back returns from a page to the list.
    const workspace = model.presentation === 'workspace';
    const compactBack = workspace ? ui.Signal.actionGroup({ document: ui.document, align: 'start', attributes: { 'data-settings-compact-back': '' },
      actions: [ui.Signal.button({ document: ui.document, text: text('title', 'Settings'), leadingSymbol: 'arrow_back', attributes: { 'data-dialog-action': 'settings-pages', id: 'settings-compact-back' } })] }) : null;
    return ui.shell({ id: 'settings-dialog', attributes: workspace ? { 'data-settings-compact-view': model.compactView === 'page' ? 'page' : 'list' } : undefined, eyebrow: text('title', 'Settings'), title: selectedPage.title, caption: text('caption', 'Preferences, integrations and connected devices.'), feedback: model.feedback || pageFeedback,
      content: ui.split({ navigationLabel: text('title', 'Settings'), navigationContent: navigation,
        detailLabel: selectedPage.title,
        detailContent: ui.Signal.dialogBody({ document: ui.document, inset: true, rhythm: 'sections', content: [ui.Signal.node('div', { document: ui.document, className: 'dialog-stack', content: [compactBack, pageBack, scopeBadge, lead(pageLead)].filter(Boolean), attributes: { 'data-settings-header': '' } }), ...detailItems].filter(Boolean) }),
      }), actions: [],
    });
  });
})(typeof window !== 'undefined' ? window : globalThis);
