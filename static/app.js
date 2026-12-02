// Papyrus browser composition root (issue #418).
window.PapyrusStartupRecovery.start({ document, application: window.PapyrusApp, reload: () => location.reload(), logger: console });
