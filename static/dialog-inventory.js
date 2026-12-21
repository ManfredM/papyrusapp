// GENERATED from design-system/dialog-inventory.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
// GENERATED review metadata. Dialog anatomy lives only in design-system/dialogs/*.js.
(function publishDialogInventory(root) {
  "use strict";
  const inventory = Object.freeze([
  {
    "id": "settings-dialog",
    "shell": "dialog--extra-wide",
    "presentation": "workspace",
    "name": "Settings",
    "group": "Preferences",
    "states": ["Model providers", "Model providers hosted", "Model providers empty", "Model providers failed", "AI defaults", "AI defaults unavailable", "Default style", "Library preparation", "Library preparation paused", "Library preparation disabled", "API keys", "Plugins", "Plugin detail", "Plugin skill", "Plugin server", "Plugin install review", "Plugin removal", "Connectivity", "Pending QR", "Paired devices", "Expired QR", "Error", "Storage and recovery", "Vault off", "Vault recovery code", "Vault on", "Vault kept elsewhere", "Vault restore summary", "Usage", "Tools", "Tools disabled", "Tools all identities", "Tools error", "Ambient listening", "Ambient listening local", "Ambient listening no model", "Ambient listening interval error", "Appearance", "Appearance custom themes", "Language", "Introduction", "Open-source licenses", "Open-source license text"],
    "versions": [1],
    "changedVersions": [1],
    "changedEvents": ["consolidated-settings-and-iroh"],
    "latestVersion": 1,
    "applicationVersion": 1,
    "applicationOwner": "static/features/settings.js",
    "compositionOwner": "settingsDialog",
    "latestCompositionOwner": "settingsDialog",
    "context": "Desktop preferences, API keys, plugins, storage and QR-paired companion devices, all managed in place (issue #1143).",
    "summaries": { "1": "Consolidated Settings with iroh QR pairing and individually revocable iPhone identities. Initial review pending." }
  },
  {
    "id": "confirm-overlay",
    "shell": "dialog--narrow",
    "name": "Confirmation",
    "group": "Decisions",
    "states": [
      "Delete document",
      "Website access"
    ],
    "versions": [
      0,
      1
    ],
    "changedVersions": [],
    "changedEvents": [],
    "latestVersion": 1,
    "applicationVersion": 1,
    "applicationOwner": "static/features/dialogs.js",
    "compositionOwner": "version1Confirm",
    "latestCompositionOwner": "version1Confirm",
    "context": "Shown after the user chooses a destructive action that requires explicit confirmation.",
    "summaries": {
      "0": "Baseline captured before the from-scratch Signal Dialog review.",
      "1": "No composition change was proposed for this Dialog in Version 1."
    }
  },
  {
    "id": "source-dialog",
    "shell": "dialog--medium",
    "name": "Chat sources",
    "group": "Sources",
    "states": [
      "Attached sources",
      "Empty"
    ],
    "versions": [
      0,
      1,
      2,
      3
    ],
    "changedVersions": [
      2,
      3
    ],
    "changedEvents": [
      "real-content-and-scale",
      "connection-path-clarity"
    ],
    "latestVersion": 3,
    "applicationVersion": 3,
    "applicationOwner": "static/features/authoring.js",
    "compositionOwner": "version3Source",
    "latestCompositionOwner": "version3Source",
    "context": "Opened from the chat context control to inspect, attach, or remove sources for the current conversation.",
    "summaries": {
      "0": "Baseline captured before the from-scratch Signal Dialog review.",
      "1": "No composition change was proposed for this Dialog in Version 1.",
      "2": "Populated the attached-source List with twelve file and folder examples while retaining swipe-only removal.",
      "3": "Connected the declared trailing Remove rails to the shared List swipe controller and retained the twelve-source fixture."
    }
  },
  {
    "id": "source-consent-dialog",
    "shell": "dialog--medium",
    "name": "Source access",
    "group": "Sources",
    "states": [
      "Review access"
    ],
    "versions": [
      0,
      1
    ],
    "changedVersions": [],
    "changedEvents": [],
    "latestVersion": 1,
    "applicationVersion": 1,
    "applicationOwner": "static/features/dialogs.js",
    "compositionOwner": "version1SourceConsent",
    "latestCompositionOwner": "version1SourceConsent",
    "context": "Shown only when a requested read follows a symbolic link beyond an already attached folder.",
    "summaries": {
      "0": "Baseline captured before the from-scratch Signal Dialog review.",
      "1": "No composition change was proposed for this Dialog in Version 1."
    }
  },
  {
    "id": "file-upload-consent-dialog",
    "shell": "dialog--medium",
    "name": "Provider upload",
    "group": "Sources",
    "states": [
      "Review upload"
    ],
    "versions": [
      0,
      1
    ],
    "changedVersions": [],
    "changedEvents": [],
    "latestVersion": 1,
    "applicationVersion": 1,
    "applicationOwner": "static/features/dialogs.js",
    "compositionOwner": "version1FileUploadConsent",
    "latestCompositionOwner": "version1FileUploadConsent",
    "context": "Shown before a local source is uploaded to a configured external model provider.",
    "summaries": {
      "0": "Baseline captured before the from-scratch Signal Dialog review.",
      "1": "No composition change was proposed for this Dialog in Version 1."
    }
  },
  {
    "id": "agent-plugins-dialog",
    "shell": "dialog--extra-wide",
    "name": "Agent plugins",
    "group": "Integrations",
    "states": [
      "Library",
      "Plugin",
      "Skill",
      "Server",
      "Server credential entry",
      "Remote server",
      "Install review",
      "Remove plugin"
    ],
    "versions": [
      0,
      1
    ],
    "changedVersions": [],
    "changedEvents": [],
    "latestVersion": 1,
    "applicationVersion": 1,
    "applicationOwner": "static/features/agent-plugins.js",
    "compositionOwner": "version1AgentPlugins",
    "latestCompositionOwner": "version1AgentPlugins",
    "context": "Opened from Integrations to install, inspect, configure, test, enable, or remove Agent Plugins.",
    "summaries": {
      "0": "Baseline captured before the from-scratch Signal Dialog review.",
      "1": "No composition change was proposed for this Dialog in Version 1."
    }
  },
  {
    "id": "author-verification-dialog",
    "shell": "dialog--wide",
    "name": "Author verification",
    "group": "Trust",
    "states": [
      "New verified author",
      "Known author",
      "Verification failed"
    ],
    "versions": [
      0,
      1,
      2,
      3
    ],
    "changedVersions": [
      1,
      2,
      3
    ],
    "changedEvents": [
      "initial-signal-rebuild",
      "real-content-and-scale",
      "connection-path-clarity"
    ],
    "latestVersion": 3,
    "applicationVersion": 3,
    "applicationOwner": "static/features/identities.js",
    "compositionOwner": "version3AuthorVerification",
    "latestCompositionOwner": "version3AuthorVerification",
    "context": "Shown after the user drops or imports a signed Papyrus document so its signature can be verified before the document enters the library; importing and remembering its author remain separate decisions.",
    "summaries": {
      "0": "Baseline captured before the from-scratch Signal Dialog review.",
      "1": "Separated document import from optional peer creation and moved technical proof into Disclosure.",
      "2": "Added the real drop/import invocation and an actionable recovery path when verification blocks import.",
      "3": "Separated importing the signed document from remembering its verified author in ordinary product language."
    }
  },
  {
    "id": "peers-dialog",
    "shell": "dialog--extra-wide",
    "presentation": "workspace",
    "name": "Sharing",
    "group": "Sharing",
    "states": [
      "Inbox",
      "Reviews",
      "Sent"
    ],
    "versions": [
      0,
      1,
      2,
      3,
      4,
      5
    ],
    "changedVersions": [
      2,
      3,
      4,
      5
    ],
    "changedEvents": [
      "real-content-and-scale",
      "sharing-split-navigation",
      "contextual-row-actions",
      "sharing-communications-separation"
    ],
    "latestVersion": 5,
    "applicationVersion": 5,
    "applicationOwner": "static/features/sharing.js",
    "compositionOwner": "version5Peers",
    "latestCompositionOwner": "version5Peers",
    "context": "Opened from Communications to inspect received documents, reviews, and sent items for the active identity.",
    "summaries": {
      "0": "Baseline captured before the from-scratch Signal Dialog review.",
      "1": "No composition change was proposed for this Dialog in Version 1.",
      "2": "Populated Inbox, Reviews, and Sent with 12–15 records so scrolling and repeated actions can be reviewed honestly.",
      "3": "Replaced exchange Tabs with full-height split List navigation and selected-section detail.",
      "4": "Moved current-document Send and Publish above the split and replaced repeated row Buttons with contextual Icon actions.",
      "5": "Separated current-document Share into its own header action and removed document actions from the identity-wide Communications manager."
    }
  },
  {
    "id": "version-dialog",
    "shell": "dialog--naming",
    "name": "Create signed version",
    "group": "Documents",
    "states": [
      "Create version",
      "Share new version"
    ],
    "versions": [
      0,
      1,
      2,
      3
    ],
    "changedVersions": [
      2,
      3
    ],
    "changedEvents": [
      "real-content-and-scale",
      "connection-path-clarity"
    ],
    "latestVersion": 3,
    "applicationVersion": 3,
    "applicationOwner": "static/features/sharing.js",
    "compositionOwner": "version3Version",
    "latestCompositionOwner": "version3Version",
    "context": "Opened when the user creates a new immutable signed version, with optional sharing to selected people.",
    "summaries": {
      "0": "Baseline captured before the from-scratch Signal Dialog review.",
      "1": "No composition change was proposed for this Dialog in Version 1.",
      "2": "Populated the selected-recipient List with ten peers and synchronized the recipient Badge.",
      "3": "Kept individual recipient editing while replacing peer terminology with ordinary people and recipient language."
    }
  },
  {
    "id": "identity-delete-dialog",
    "shell": "dialog--naming",
    "name": "Delete identity",
    "group": "People",
    "states": [
      "Confirm deletion"
    ],
    "versions": [
      0,
      1
    ],
    "changedVersions": [],
    "changedEvents": [],
    "latestVersion": 1,
    "applicationVersion": 1,
    "applicationOwner": "static/features/identities.js",
    "compositionOwner": "version1IdentityDelete",
    "latestCompositionOwner": "version1IdentityDelete",
    "context": "Opened from People after the user chooses to permanently delete an eligible identity.",
    "summaries": {
      "0": "Baseline captured before the from-scratch Signal Dialog review.",
      "1": "No composition change was proposed for this Dialog in Version 1."
    }
  },
  {
    "id": "identity-retire-dialog",
    "shell": "dialog--medium",
    "name": "Retire identity",
    "group": "People",
    "states": [
      "Review retirement"
    ],
    "versions": [
      0,
      1
    ],
    "changedVersions": [
      1
    ],
    "changedEvents": [
      "initial-signal-rebuild"
    ],
    "latestVersion": 1,
    "applicationVersion": 1,
    "applicationOwner": "static/features/identities.js",
    "compositionOwner": "version1IdentityRetire",
    "latestCompositionOwner": "version1IdentityRetire",
    "context": "Opened from People when an identity is retired and recovery continuity must be proved or deliberately lost.",
    "summaries": {
      "0": "Baseline captured before the from-scratch Signal Dialog review.",
      "1": "Replaced action-shaped fields with explicit backup selection and verification actions."
    }
  },
  {
    "id": "copy-to-identity-dialog",
    "shell": "dialog--naming",
    "name": "Copy to another identity",
    "group": "Documents",
    "states": [
      "Choose destination",
      "Destination selected",
      "Shared document",
      "Immutable received document",
      "Copy complete"
    ],
    "versions": [
      0,
      1
    ],
    "changedVersions": [
      0,
      1
    ],
    "changedEvents": [
      "initial-cross-identity-copy-proposal"
    ],
    "latestVersion": 1,
    "applicationVersion": 1,
    "applicationOwner": "static/features/library.js",
    "compositionOwner": "version0CopyToIdentity",
    "latestCompositionOwner": "version0CopyToIdentity",
    "context": "Opened from the current document to create a non-destructive copy owned by another established local identity.",
    "summaries": {
      "0": "Introduces explicit destination selection, a persistent non-destructive boundary, shared-document caution, and separate stay or switch completion choices.",
      "1": "Adds the immutable-received boundary, complete localization, and the production library controller as the application owner."
    }
  },
  {
    "id": "send-dialog",
    "shell": "dialog--naming",
    "name": "Send document",
    "group": "Sharing",
    "states": [
      "Choose recipients",
      "Ready to send",
      "No people"
    ],
    "versions": [
      0,
      1,
      2,
      3,
      4
    ],
    "changedVersions": [
      1,
      2,
      3,
      4
    ],
    "changedEvents": [
      "initial-signal-rebuild",
      "real-content-and-scale",
      "connection-path-clarity",
      "recipient-availability"
    ],
    "latestVersion": 4,
    "applicationVersion": 4,
    "applicationOwner": "static/features/sharing.js",
    "compositionOwner": "version4Send",
    "latestCompositionOwner": "version4Send",
    "context": "Opened from direct sharing for the current document after available people have been loaded for the active identity.",
    "summaries": {
      "0": "Baseline captured before the from-scratch Signal Dialog review.",
      "1": "Composed recipient filtering, selected count, List, and Card-header Switches inside one canonical Recipients Card.",
      "2": "Added twelve peers and case-insensitive contains filtering while preserving wildcard matching, selection, and canonical Card slots.",
      "3": "Separated delivery capability from selection, added optional send-only visibility, and removed Send-to controls from peers who cannot receive.",
      "4": "Shows Ready people as selectable and puts people who still need setup behind one explicit availability control."
    }
  },
  {
    "id": "sharing-activity-dialog",
    "shell": "dialog--naming",
    "name": "Sharing activity",
    "group": "Sharing",
    "states": [
      "Recent activity",
      "Empty"
    ],
    "versions": [
      0,
      1,
      2
    ],
    "changedVersions": [
      2
    ],
    "changedEvents": [
      "real-content-and-scale"
    ],
    "latestVersion": 2,
    "applicationVersion": 2,
    "applicationOwner": "static/features/sharing.js",
    "compositionOwner": "version2SharingActivity",
    "latestCompositionOwner": "version2SharingActivity",
    "context": "Opened from direct sharing to inspect durable delivery and maintained-copy activity.",
    "summaries": {
      "0": "Baseline captured before the from-scratch Signal Dialog review.",
      "1": "No composition change was proposed for this Dialog in Version 1.",
      "2": "Populated recent delivery activity with twelve truthful direct-delivery, prepared-email, and maintained-copy outcomes, with compact facts aligned to row titles and actions."
    }
  },
  {
    "id": "people-dialog",
    "shell": "dialog--extra-wide",
    "presentation": "workspace",
    "name": "People",
    "group": "People",
    "states": [
      "How connecting works",
      "Loading identities",
      "Active identity",
      "Inactive identity",
      "Retired identity",
      "Nobody yet"
    ],
    "versions": [
      0,
      1,
      2,
      3,
      4,
      5,
      6,
      7
    ],
    "changedVersions": [
      1,
      2,
      3,
      4,
      5,
      6,
      7
    ],
    "changedEvents": [
      "initial-signal-rebuild",
      "real-content-and-scale",
      "connection-path-clarity",
      "recipient-availability",
      "interaction-conformance",
      "invite-accept-connected",
      "people-workspace"
    ],
    "latestVersion": 7,
    "applicationVersion": 7,
    "applicationOwner": "static/features/identities.js",
    "compositionOwner": "version7People",
    "latestCompositionOwner": "version7People",
    "context": "The People workspace on the rail: identities, the chosen identity's people and one person side by side (issue #1481).",
    "summaries": {
      "0": "Baseline captured before the from-scratch Signal Dialog review.",
      "1": "Added identity Tabs, Active state, inactive activation, connection details, and a dedicated new-identity Tab.",
      "2": "Added truthful ten-peer collections, editable identity and peer names, direction Badges, framed details, removal, and visible inactive activation.",
      "3": "Moved peers into the canonical filtered List, exposed both direction facts and their real request actions, and restored normal right-aligned Button sizing.",
      "4": "Reduced relationship summaries to Remembered, Partly connected, or Connected while preserving exact directions and gap-closing actions in details.",
      "5": "Restored the separately displayed one-time recovery code after a successful identity backup and bound it to the identity that produced it.",
      "6": "Connect card is Invite someone / Accept invite / How connecting works; relationship rows stay Remembered, Waiting, or Connected (issue #476).",
      "7": "Option C (issue #1481): People is a workspace with one column each for identities, people and the chosen person, folding to two and one columns. Identity settings and New identity open as their own Dialogs."
    }
  },
  {
    "id": "identity-settings-dialog",
    "shell": "dialog--naming",
    "name": "Identity settings",
    "group": "People",
    "states": [
      "Identity in use",
      "Identity not in use",
      "Backup created",
      "Retired identity"
    ],
    "versions": [
      1
    ],
    "changedVersions": [
      1
    ],
    "changedEvents": [
      "people-workspace"
    ],
    "latestVersion": 1,
    "applicationVersion": 1,
    "applicationOwner": "static/features/identities.js",
    "compositionOwner": "renderIdentitySettings",
    "latestCompositionOwner": "renderIdentitySettings",
    "context": "Opened from Identity settings in the People workspace for the identity People shows (issue #1481).",
    "summaries": {
      "1": "Receiving, Safekeeping and Remove as List sections, then the facts. The identity in use cannot be retired; only a retired identity can be deleted."
    }
  },
  {
    "id": "identity-new-dialog",
    "shell": "dialog--naming",
    "name": "New identity",
    "group": "People",
    "states": [
      "Empty name",
      "Named"
    ],
    "versions": [
      1
    ],
    "changedVersions": [
      1
    ],
    "changedEvents": [
      "people-workspace"
    ],
    "latestVersion": 1,
    "applicationVersion": 1,
    "applicationOwner": "static/features/identities.js",
    "compositionOwner": "renderIdentityNew",
    "latestCompositionOwner": "renderIdentityNew",
    "context": "Opened from New identity in the People workspace (issue #1481).",
    "summaries": {
      "1": "One Name field; Create identity waits for a name that is not blank."
    }
  },
  {
    "id": "invite-dialog",
    "shell": "dialog--naming",
    "name": "Invite someone",
    "group": "People",
    "states": [
      "Before creation",
      "Invitation ready"
    ],
    "versions": [
      0,
      1,
      2,
      3
    ],
    "changedVersions": [
      2,
      3
    ],
    "changedEvents": [
      "real-content-and-scale",
      "invite-accept-connected"
    ],
    "latestVersion": 3,
    "applicationVersion": 3,
    "applicationOwner": "static/features/sharing.js",
    "compositionOwner": "version3Invite",
    "latestCompositionOwner": "version3Invite",
    "context": "Opened from People when the user prepares the normal invitation path.",
    "summaries": {
      "0": "Baseline captured before the from-scratch Signal Dialog review.",
      "1": "No composition change was proposed for this Dialog in Version 1.",
      "3": "Name, optional email, and a lifetime disclosure; then Write email first and more ways after Create (issue #476)."
    }
  },
  {
    "id": "redeem-dialog",
    "shell": "dialog--naming",
    "name": "Accept invite",
    "group": "People",
    "states": [
      "Paste invitation",
      "Connection created"
    ],
    "versions": [
      0,
      1,
      2,
      3
    ],
    "changedVersions": [
      1,
      2,
      3
    ],
    "changedEvents": [
      "initial-signal-rebuild",
      "real-content-and-scale",
      "invite-accept-connected"
    ],
    "latestVersion": 3,
    "applicationVersion": 3,
    "applicationOwner": "static/features/sharing.js",
    "compositionOwner": "version3Redeem",
    "latestCompositionOwner": "version3Redeem",
    "context": "Opened from People when the user accepts an invitation.",
    "summaries": {
      "0": "Baseline captured before the from-scratch Signal Dialog review.",
      "1": "Removed the invented review route and presented the real direction decision plus result.",
      "3": "One Accept action opens both directions. Success names Connected, not You → them (issue #476)."
    }
  },
  {
    "id": "ask-dialog",
    "shell": "dialog--naming",
    "note": "REQ-PAP-149 / DET-PAP-127: the client half of REQ-PAP-146's knock.",
    "name": "Ask to accept documents",
    "group": "People",
    "states": [
      "Write request"
    ],
    "versions": [
      0,
      1,
      2
    ],
    "changedVersions": [
      2
    ],
    "changedEvents": [
      "real-content-and-scale"
    ],
    "latestVersion": 2,
    "applicationVersion": 2,
    "applicationOwner": "static/features/sharing.js",
    "compositionOwner": "version2Ask",
    "latestCompositionOwner": "version2Ask",
    "context": "Opened from a remembered person when the user tries the secondary request path for one missing direction.",
    "summaries": {
      "0": "Baseline captured before the from-scratch Signal Dialog review.",
      "1": "No composition change was proposed for this Dialog in Version 1."
    }
  },
  {
    "id": "review-share-dialog",
    "shell": "dialog--wide",
    "name": "Share review",
    "group": "Sharing",
    "states": [
      "Review comments"
    ],
    "versions": [
      0,
      1,
      2,
      3
    ],
    "changedVersions": [
      2,
      3
    ],
    "changedEvents": [
      "real-content-and-scale",
      "connection-path-clarity"
    ],
    "latestVersion": 3,
    "applicationVersion": 3,
    "applicationOwner": "static/features/canvas.js",
    "compositionOwner": "version3ReviewShare",
    "latestCompositionOwner": "version3ReviewShare",
    "context": "Opened from the review sidebar when the user shares the current review comments with an available person.",
    "summaries": {
      "0": "Baseline captured before the from-scratch Signal Dialog review.",
      "1": "No composition change was proposed for this Dialog in Version 1.",
      "2": "Populated the bounded review preview with ten comments and synchronized the title and count Badge.",
      "3": "Replaced technical peer wording with the selected person's clear delivery readiness."
    }
  },
  {
    "id": "remember-author-dialog",
    "shell": "dialog--naming",
    "name": "Remember author",
    "group": "People",
    "states": [
      "Name author"
    ],
    "versions": [
      0,
      1,
      2,
      3
    ],
    "changedVersions": [
      1,
      2,
      3
    ],
    "changedEvents": [
      "initial-signal-rebuild",
      "real-content-and-scale",
      "connection-path-clarity"
    ],
    "latestVersion": 3,
    "applicationVersion": 3,
    "applicationOwner": "static/features/sharing.js",
    "compositionOwner": "version3RememberAuthor",
    "latestCompositionOwner": "version3RememberAuthor",
    "context": "Opened from People → Remember author after Papyrus verifies a signed document's embedded author introduction. It remembers the author and does not import that document or set up document exchange.",
    "summaries": {
      "0": "Baseline captured before the from-scratch Signal Dialog review.",
      "1": "Separated the People/Add-from-document peer-naming journey from document import.",
      "2": "Added a precise invocation explanation and kept the verified introduction-to-peer action distinct from import.",
      "3": "Renamed the standalone journey to Remember author and made its no-import, no-exchange effect explicit."
    }
  },
  {
    "id": "export-offer-dialog",
    "shell": "",
    "note": "REQ-PAP-126: asked once per document and folder, right after a save.",
    "name": "Maintained copy",
    "group": "Documents",
    "states": [
      "Choose export"
    ],
    "versions": [
      0,
      1
    ],
    "changedVersions": [
      1
    ],
    "changedEvents": [
      "initial-signal-rebuild"
    ],
    "latestVersion": 1,
    "applicationVersion": 1,
    "applicationOwner": "static/features/shell.js",
    "compositionOwner": "version1ExportOffer",
    "latestCompositionOwner": "version1ExportOffer",
    "context": "Shown after a signed file has already been saved, to decide whether later publications should update that same file.",
    "summaries": {
      "0": "Baseline captured before the from-scratch Signal Dialog review.",
      "1": "Clarified that export already succeeded and added transient, persistent-decline, and accept decisions."
    }
  },
  {
    "id": "export-dialog",
    "shell": "",
    "name": "Export status",
    "group": "Documents",
    "states": [
      "Up to date",
      "Failed"
    ],
    "versions": [
      0,
      1
    ],
    "changedVersions": [],
    "changedEvents": [],
    "latestVersion": 1,
    "applicationVersion": 1,
    "applicationOwner": "static/features/shell.js",
    "compositionOwner": "version1Export",
    "latestCompositionOwner": "version1Export",
    "context": "Opened from the maintained-copy status after the user has enabled automatic updates for a saved signed file.",
    "summaries": {
      "0": "Baseline captured before the from-scratch Signal Dialog review.",
      "1": "No composition change was proposed for this Dialog in Version 1."
    }
  },
  {
    "id": "storage-dialog",
    "shell": "dialog--medium",
    "name": "Storage and recovery",
    "group": "Library",
    "states": ["Protected", "Chosen folder", "Repaired", "Read-only", "Local", "Preparing", "Copying", "Verifying", "Library choice", "Occupied folder", "Library copies", "Switching", "Unavailable"],
    "versions": [0],
    "changedVersions": [0],
    "changedEvents": ["protected-icloud-library", "storage-copy-progress", "storage-verification-progress", "storage-preparation-progress", "storage-library-choice", "storage-library-copies"],
    "latestVersion": 0,
    "applicationVersion": 0,
    "applicationOwner": "static/features/shell.js",
    "compositionOwner": "version0Storage",
    "latestCompositionOwner": "version0Storage",
    "context": "Opened from Storage and recovery in Settings to inspect protection, verify recovery, reveal the package, migrate to another safe folder, or return a writable selected library to this Mac.",
    "summaries": {"0": "Introduced protected storage status, verification, recovery evidence, reveal, safe location migration, and verified return to this Mac."}
  },
  {
    "id": "model-load-dialog",
    "shell": "",
    "name": "Prepare local model",
    "group": "Integrations",
    "states": [
      "Preparing",
      "Failed"
    ],
    "versions": [
      0,
      1
    ],
    "changedVersions": [],
    "changedEvents": [],
    "latestVersion": 1,
    "applicationVersion": 1,
    "applicationOwner": "static/features/authoring.js",
    "compositionOwner": "version1ModelLoad",
    "latestCompositionOwner": "version1ModelLoad",
    "context": "Shown on first use of a local model while Papyrus checks, downloads, and verifies the pinned model files.",
    "summaries": {
      "0": "Baseline captured before the from-scratch Signal Dialog review.",
      "1": "No composition change was proposed for this Dialog in Version 1."
    }
  },
  {
    "id": "ambient-workspace-dialog",
    "shell": "dialog--workspace",
    "name": "Ambient listening",
    "group": "Documents",
    "states": [
      "Ready",
      "Listening",
      "Paused",
      "Without speaker labels",
      "Falling behind",
      "Recovered"
    ],
    "versions": [
      1
    ],
    "changedVersions": [
      1
    ],
    "changedEvents": [
      "ambient-workspace-modal"
    ],
    "latestVersion": 1,
    "applicationVersion": 1,
    "applicationOwner": "static/features/ambient-workspace.js",
    "compositionOwner": "renderAmbientWorkspace",
    "latestCompositionOwner": "renderAmbientWorkspace",
    "context": "Opened from the chat input of a document conversation; covers the window but a margin while Papyrus listens to a conversation (issues #1092, #1100).",
    "summaries": {
      "1": "Modal workspace with a time-column transcript, a fixed Hearing line and feedback beside its turn. Owner-approved design 2026-10-19."
    }
  },
  {
    "id": "whats-new-dialog",
    "shell": "dialog--medium",
    "name": "What's new",
    "group": "Preferences",
    "states": [
      "Latest release",
      "Skipped versions"
    ],
    "versions": [
      1
    ],
    "changedVersions": [
      1
    ],
    "changedEvents": [
      "whats-new"
    ],
    "latestVersion": 1,
    "applicationVersion": 1,
    "applicationOwner": "static/features/settings.js",
    "compositionOwner": "renderWhatsNew",
    "latestCompositionOwner": "renderWhatsNew",
    "context": "Shown once on the first start after Papyrus was updated, and again from Settings, Introduction (issue #1531).",
    "summaries": {
      "1": "Each release since the last version run: version and date, headline, paragraphs and the Added / Changed / Fixed lists, from the owner-approved release text."
    }
  },
  {
    "id": "email-dialog",
    "shell": "dialog--medium",
    "name": "Send by email",
    "group": "Sharing",
    "states": [
      "Ready",
      "Copied",
      "Error"
    ],
    "versions": [
      1
    ],
    "changedVersions": [
      1
    ],
    "changedEvents": [
      "formatted-email-phase1"
    ],
    "latestVersion": 1,
    "applicationVersion": 1,
    "applicationOwner": "static/features/canvas.js",
    "compositionOwner": "renderEmailDialog",
    "latestCompositionOwner": "renderEmailDialog",
    "context": "Opened from the document header Send by email button to copy a formatted email for webmail, open a cross-platform .eml draft, or attach a signed HTML document (issue #2413).",
    "summaries": {
      "1": "Three choices for sending a document by email: Copy formatted email (primary), Open formatted draft (.eml), and Attach signed document (REQ-PAP-045)."
    }
  }
]);
  root.PapyrusDialogInventory = inventory;
  if (typeof module === "object" && module.exports) module.exports = inventory;
})(typeof window !== "undefined" ? window : globalThis);
