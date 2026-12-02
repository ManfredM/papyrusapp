(function (root, factory) {
  const api = factory();
  if (typeof module === 'object' && module.exports) module.exports = api;
  else root.PapyrusReviewActions = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  function decisionMap(decisions) {
    return new Map((Array.isArray(decisions) ? decisions : []).map(item => [
      String(item.comment_id || ''), String(item.state || ''),
    ]));
  }

  function unresolvedCount(reviews) {
    return (Array.isArray(reviews) ? reviews : []).reduce((total, review) => {
      const comments = review && review.envelope && review.envelope.payload
        ? review.envelope.payload.comments : [];
      const decided = decisionMap(review && review.decisions);
      return total + comments.filter(comment => !decided.has(String(comment.comment_id))).length;
    }, 0);
  }

  function instruction(comment, resolution, wording) {
    const state = resolution && resolution.state || 'removed';
    const target = resolution && typeof resolution.target_html === 'string'
      ? resolution.target_html : null;
    const values = {
      comment: String(comment && comment.text || ''),
      context: String(comment && comment.target && comment.target.context || ''),
    };
    return {
      message: state === 'removed' ? wording.removed(values) : wording.resolved(values),
      target: state === 'removed' ? null : target,
    };
  }

  return Object.freeze({ decisionMap, unresolvedCount, instruction });
});
