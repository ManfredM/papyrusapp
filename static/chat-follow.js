// DET-PAP-016 5a / REQ-PAP-243: follow the dialog log only at the bottom.
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusChatFollow = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  const DEFAULT_SLACK = 24;

  function distanceFromEnd(log) {
    return (Number(log.scrollHeight) || 0)
      - (Number(log.clientHeight) || 0)
      - (Number(log.scrollTop) || 0);
  }

  function atEnd(log, slack) {
    const allowance = slack == null ? DEFAULT_SLACK : slack;
    return distanceFromEnd(log) <= allowance;
  }

  function bind(log, hint, options) {
    if (!log) throw new TypeError('chat follow log is required');
    const slack = options && Number.isFinite(options.slack) ? options.slack : DEFAULT_SLACK;
    let following = true;

    function hideHint() {
      if (hint) hint.hidden = true;
    }

    function showHint() {
      if (hint) hint.hidden = false;
    }

    function stick() {
      if (following) {
        log.scrollTop = log.scrollHeight;
        hideHint();
        return true;
      }
      showHint();
      return false;
    }

    function syncFromScroll() {
      if (atEnd(log, slack)) {
        following = true;
        hideHint();
      } else {
        following = false;
      }
    }

    function resume() {
      following = true;
      hideHint();
      log.scrollTop = log.scrollHeight;
    }

    function capture() {
      return Object.freeze({
        following,
        scrollTop: Math.max(0, Number(log.scrollTop) || 0),
        hintVisible: !!hint && !hint.hidden,
      });
    }

    function restore(snapshot, options) {
      if (!snapshot || snapshot.following) {
        resume();
        return;
      }
      following = false;
      const end = Math.max(0, distanceFromEnd({
        scrollHeight: log.scrollHeight,
        clientHeight: log.clientHeight,
        scrollTop: 0,
      }));
      log.scrollTop = Math.min(Math.max(0, Number(snapshot.scrollTop) || 0), end);
      if (snapshot.hintVisible || (options && options.newMessages)) showHint();
      else hideHint();
    }

    if (typeof log.addEventListener === 'function') {
      log.addEventListener('scroll', syncFromScroll, { passive: true });
    }
    if (hint && typeof hint.addEventListener === 'function') {
      hint.addEventListener('click', resume);
    }
    hideHint();
    return {
      stick,
      resume,
      capture,
      restore,
      syncFromScroll,
      atEnd: () => atEnd(log, slack),
      isFollowing: () => following,
    };
  }

  return { DEFAULT_SLACK, distanceFromEnd, atEnd, bind };
});
