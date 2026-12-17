// Papyrus — pure projections and state transitions for horizontal document
// version navigation, comparison, and per-change conversation targeting
// (REQ-PAP-468, REQ-PAP-469, DET-PAP-492, DET-PAP-493, issue #2359).
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusVersionTimelineState = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  function createInitialState() {
    return {
      open: false,
      loading: false,
      error: null,
      timeline: null,
      nodes: [],
      mode: 'live', // 'live' | 'preview' | 'compare'
      selectedKey: null,
      compareFrom: null,
      compareTo: null,
      comparePicking: false,
      sideBySide: false,
      proofOpen: false,
      diff: null,
      diffIndex: 0,
      selectedChange: null,
    };
  }

  function sanitizePlainText(text) {
    return String(text || '')
      .replace(/<[^>]*>/g, ' ')
      .replace(/[<>]/g, ' ')
      .replace(/\s+/g, ' ')
      .trim();
  }

  function shareCount(shares) {
    if (!shares) return 0;
    const peers = Number(shares.peer_count) || 0;
    const downloads = Number(shares.download_count) || 0;
    const emails = Number(shares.email_count) || 0;
    return peers + downloads + emails;
  }

  function projectNodes(timeline) {
    if (!timeline || !Array.isArray(timeline.versions)) return [];
    const nodes = [];
    let previousAuthor = null;

    for (let i = 0; i < timeline.versions.length; i += 1) {
      const entry = timeline.versions[i];
      const status = entry.artifact_status || 'intact';
      const intact = status === 'intact';
      const authorChanged = previousAuthor !== null && previousAuthor !== entry.author;
      previousAuthor = entry.author || previousAuthor;
      const totalShares = shareCount(entry.shares);
      nodes.push({
        key: String(entry.version),
        kind: 'version',
        selector: String(entry.version),
        version: entry.version,
        index: entry.index,
        timestamp: entry.timestamp || '',
        author: entry.author || '',
        authorLabel: entry.author_label || '',
        ownNode: Boolean(entry.own_node),
        contentHash: entry.content_hash || '',
        proofSchema: entry.proof_schema || 0,
        proofAlgorithm: entry.proof_algorithm || '',
        proofStrength: entry.proof_strength || '',
        pqFingerprint: entry.pq_fingerprint || null,
        artifactStatus: status,
        artifactDetail: entry.artifact_detail || null,
        shares: entry.shares || {
          peer_count: 0,
          download_count: 0,
          email_count: 0,
          peers: [],
          downloads: [],
          emails: [],
        },
        shareCount: totalShares,
        packageId: entry.package_id || null,
        handoverBoundary: Boolean(entry.handover_boundary || authorChanged),
        authorChanged,
        // Every published/received version is strictly immutable.
        immutable: true,
        previewable: intact,
        comparable: intact,
        deliverable: intact,
      });
    }

    if (!timeline.immutable && timeline.working_draft_modified) {
      nodes.push({
        key: 'current',
        kind: 'working_draft',
        selector: 'current',
        version: null,
        index: null,
        timestamp: '',
        author: '',
        authorLabel: '',
        ownNode: true,
        contentHash: '',
        proofSchema: 0,
        proofAlgorithm: '',
        proofStrength: '',
        pqFingerprint: null,
        artifactStatus: 'intact',
        artifactDetail: null,
        shares: {
          peer_count: 0,
          download_count: 0,
          email_count: 0,
          peers: [],
          downloads: [],
          emails: [],
        },
        shareCount: 0,
        packageId: null,
        handoverBoundary: false,
        authorChanged: false,
        immutable: false,
        previewable: true,
        comparable: true,
        deliverable: false,
      });
    }

    return nodes;
  }

  function findNode(nodes, key) {
    if (key == null) return null;
    const target = String(key);
    return nodes.find((n) => n.key === target) || null;
  }

  function defaultSelectedKey(timeline, nodes) {
    if (!nodes.length) return null;
    if (timeline && !timeline.immutable && timeline.working_draft_modified) {
      return 'current';
    }
    return nodes[nodes.length - 1].key;
  }

  function applyTimeline(state, timeline) {
    const nodes = projectNodes(timeline);
    const prevKey = state.selectedKey && findNode(nodes, state.selectedKey)
      ? state.selectedKey
      : defaultSelectedKey(timeline, nodes);
    const keepCompare = state.mode === 'compare'
      && findNode(nodes, state.compareFrom)?.comparable
      && findNode(nodes, state.compareTo)?.comparable;
    if (keepCompare) {
      return {
        ...state,
        loading: false,
        error: null,
        timeline,
        nodes,
        selectedKey: prevKey,
      };
    }
    const prevNode = findNode(nodes, prevKey);
    const keepPreview = state.mode === 'preview' && prevNode && prevNode.previewable && prevNode.kind !== 'working_draft';
    return {
      ...state,
      loading: false,
      error: null,
      timeline,
      nodes,
      selectedKey: prevKey,
      mode: keepPreview ? 'preview' : 'live',
      compareFrom: null,
      compareTo: null,
      comparePicking: false,
      sideBySide: false,
      diff: null,
      diffIndex: 0,
      selectedChange: null,
      proofOpen: keepPreview ? state.proofOpen : false,
    };
  }

  function openTimeline(state, timeline = null) {
    const next = timeline ? applyTimeline({ ...state, open: true }, timeline) : { ...state, open: true };
    if (!next.selectedKey && next.nodes.length) {
      next.selectedKey = defaultSelectedKey(next.timeline, next.nodes);
    }
    return next;
  }

  function closeTimeline(state) {
    return {
      ...state,
      open: false,
      proofOpen: false,
    };
  }

  function indexOfKey(nodes, key) {
    if (key == null) return -1;
    const target = String(key);
    return nodes.findIndex((n) => n.key === target);
  }

  function currentFocusKey(state) {
    if (state.mode === 'compare' && state.compareFrom != null) return state.compareFrom;
    return state.selectedKey || defaultSelectedKey(state.timeline, state.nodes);
  }

  function canStepOlder(state) {
    const idx = indexOfKey(state.nodes, currentFocusKey(state));
    return idx > 0;
  }

  function canStepNewer(state) {
    const idx = indexOfKey(state.nodes, currentFocusKey(state));
    return idx >= 0 && idx < state.nodes.length - 1;
  }

  function selectNode(state, key) {
    const node = findNode(state.nodes, key);
    if (!node) return state;

    if (state.comparePicking) {
      const fromKey = state.compareFrom || defaultSelectedKey(state.timeline, state.nodes);
      const fromNode = findNode(state.nodes, fromKey);
      if (node.key !== fromKey && fromNode && fromNode.comparable && node.comparable) {
        const fromIdx = indexOfKey(state.nodes, fromNode.key);
        const toIdx = indexOfKey(state.nodes, node.key);
        const orderedFrom = fromIdx <= toIdx ? fromNode.key : node.key;
        const orderedTo = fromIdx <= toIdx ? node.key : fromNode.key;
        return {
          ...state,
          mode: 'compare',
          selectedKey: orderedTo,
          compareFrom: orderedFrom,
          compareTo: orderedTo,
          comparePicking: false,
          proofOpen: false,
          diffIndex: 0,
          selectedChange: null,
        };
      }
      if (!node.comparable) {
        return {
          ...state,
          comparePicking: false,
          selectedKey: node.key,
          mode: 'preview',
          compareFrom: null,
          compareTo: null,
          diff: null,
          selectedChange: null,
        };
      }
    }

    if (node.kind === 'working_draft') {
      return returnToCurrent(state);
    }

    return {
      ...state,
      selectedKey: node.key,
      mode: 'preview',
      compareFrom: null,
      compareTo: null,
      comparePicking: false,
      sideBySide: false,
      diff: null,
      diffIndex: 0,
      selectedChange: null,
      proofOpen: node.previewable ? state.proofOpen : false,
    };
  }

  function stepSelection(state, direction) {
    const nodes = state.nodes || [];
    if (!nodes.length) return state;
    const idx = indexOfKey(nodes, currentFocusKey(state));
    if (idx < 0) return state;
    const nextIdx = direction === 'older' ? idx - 1 : idx + 1;
    if (nextIdx < 0 || nextIdx >= nodes.length) return state;
    const target = nodes[nextIdx];
    return {
      ...state,
      selectedKey: target.key,
      mode: target.kind === 'working_draft' ? 'live' : 'preview',
      compareFrom: null,
      compareTo: null,
      comparePicking: false,
      sideBySide: false,
      diff: null,
      diffIndex: 0,
      selectedChange: null,
      proofOpen: false,
    };
  }

  function enterCompare(state) {
    const comparable = (state.nodes || []).filter((n) => n.comparable);
    if (comparable.length < 2) return state;
    if (state.mode === 'compare') {
      return exitCompare(state);
    }
    const focus = findNode(state.nodes, state.selectedKey) || comparable[comparable.length - 1];
    let fromNode = null;
    let toNode = null;
    const focusCompIdx = comparable.findIndex((n) => n.key === focus.key);
    if (focusCompIdx > 0) {
      fromNode = comparable[focusCompIdx - 1];
      toNode = comparable[focusCompIdx];
    } else if (focus.comparable) {
      fromNode = comparable[0];
      toNode = comparable[comparable.length - 1];
    } else {
      fromNode = comparable[comparable.length - 2];
      toNode = comparable[comparable.length - 1];
    }
    return {
      ...state,
      mode: 'compare',
      compareFrom: fromNode.key,
      compareTo: toNode.key,
      comparePicking: false,
      selectedKey: fromNode.key,
      proofOpen: false,
      diff: null,
      diffIndex: 0,
      selectedChange: null,
    };
  }

  function exitCompare(state) {
    const target = findNode(state.nodes, state.compareFrom || state.selectedKey);
    if (!target || target.kind === 'working_draft') {
      return returnToCurrent(state);
    }
    return {
      ...state,
      mode: 'preview',
      selectedKey: target.key,
      compareFrom: null,
      compareTo: null,
      comparePicking: false,
      sideBySide: false,
      diff: null,
      diffIndex: 0,
      selectedChange: null,
    };
  }

  function returnToCurrent(state) {
    const fallbackKey = defaultSelectedKey(state.timeline, state.nodes);
    const isImmutableOnly = Boolean(state.timeline && state.timeline.immutable);
    return {
      ...state,
      mode: isImmutableOnly && fallbackKey != null ? 'preview' : 'live',
      selectedKey: fallbackKey,
      compareFrom: null,
      compareTo: null,
      comparePicking: false,
      sideBySide: false,
      proofOpen: false,
      diff: null,
      diffIndex: 0,
      selectedChange: null,
    };
  }

  function buildActiveVersionView(state) {
    if (!state || state.mode === 'live') return null;
    if (state.mode === 'compare' && state.compareFrom != null && state.compareTo != null) {
      return {
        compare_from: String(state.compareFrom),
        compare_to: String(state.compareTo),
      };
    }
    if (state.mode === 'preview' && state.selectedKey != null && state.selectedKey !== 'current') {
      const parsed = Number(state.selectedKey);
      if (Number.isInteger(parsed) && parsed >= 0) {
        return { viewing_version: parsed };
      }
    }
    return null;
  }

  function formatNodeLabel(key, translate) {
    if (key === 'current') {
      return translate ? translate('versionTimeline.workingDraft') : 'Working draft';
    }
    return translate
      ? translate('versionTimeline.versionNumber', { version: key })
      : `Version ${key}`;
  }

  function buildExplainChangesPrompt(state, translate) {
    const fromLabel = formatNodeLabel(state.compareFrom ?? state.selectedKey ?? '0', translate);
    const toLabel = formatNodeLabel(state.compareTo ?? 'current', translate);
    if (translate) {
      return sanitizePlainText(translate('versionTimeline.explainPrompt', { from: fromLabel, to: toLabel }));
    }
    return `Explain in plain language what changed between ${fromLabel} and ${toLabel}.`;
  }

  function buildDiffChangePrompt(state, change, intent, translate) {
    const fromLabel = formatNodeLabel(state.compareFrom ?? '0', translate);
    const toLabel = formatNodeLabel(state.compareTo ?? 'current', translate);
    const summary = sanitizePlainText(change && change.summary ? change.summary : '');
    const kind = sanitizePlainText(change && change.kind ? change.kind : 'change');
    const target = sanitizePlainText(change && (change.target_id || change.targetId) ? (change.target_id || change.targetId) : '');
    const scope = target ? ` (passage ${target})` : '';

    if (intent === 'bring_back') {
      if (translate) {
        return sanitizePlainText(translate('versionTimeline.bringBackPrompt', {
          from: fromLabel,
          to: toLabel,
          summary: summary || kind,
          scope,
        }));
      }
      return `Compare ${fromLabel} with ${toLabel}: bring back the ${fromLabel} version of "${summary || kind}"${scope} into my current working draft without altering ${fromLabel}.`;
    }

    if (translate) {
      return sanitizePlainText(translate('versionTimeline.askChangePrompt', {
        from: fromLabel,
        to: toLabel,
        summary: summary || kind,
        scope,
      }));
    }
    return `About the difference between ${fromLabel} and ${toLabel} (${summary || kind}${scope}): explain what changed and why.`;
  }

  return {
    createInitialState,
    projectNodes,
    applyTimeline,
    openTimeline,
    closeTimeline,
    selectNode,
    stepSelection,
    canStepOlder,
    canStepNewer,
    enterCompare,
    exitCompare,
    returnToCurrent,
    buildActiveVersionView,
    buildExplainChangesPrompt,
    buildDiffChangePrompt,
    formatNodeLabel,
    sanitizePlainText,
  };
});
