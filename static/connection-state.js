// Papyrus outbound connection state (UT-PAP-168 / DET-PAP-136 / DD-103 /
// REQ-PAP-154).
//
// Production GET /api/peers projects outbound, inbound, and relationship in
// crate::connection_state. This module is a dual of that algorithm for unit
// tests. Sharing and People must display the API fields, not call these
// functions on live data.
//
// Whether *this* user may send to an identity is decided on that identity's
// machine, so it can never be read here. What can be read is evidence, and
// there are exactly four pieces of it — two that prove the remote node admitted
// us, and two that record an act which may have opened the direction without
// telling us. The surface needs three states out of that, because two could
// describe a relationship but could not decide whether to offer a send action,
// which is how a row came to say "nothing can be sent yet" beside an enabled
// Send button whose only outcome was a failure (issue #304).
//
// Pure over its inputs, so the derivation is testable without a DOM and cannot
// fetch, cache, or decide anything else.
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusConnectionState = api;
})(typeof self !== 'undefined' ? self : this, function () {
  'use strict';

  /** A delivery landed, or a redemption we performed succeeded. */
  const ADMITTED = 'admitted';
  /** An act exists that may have opened the direction without telling us. */
  const UNTESTED = 'untested';
  /** No such act. Nothing gives us a reason to think a delivery can land. */
  const CLOSED = 'closed';

  function nonEmpty(value) {
    return typeof value === 'string' && value !== '';
  }

  /**
   * The outbound state of one identity, strongest first.
   *
   * Deliberately reads nothing about *inbound* consent: that they may send to
   * us says nothing whatever about whether we may send to them, and conflating
   * the two is the mistake this function exists to prevent.
   *
   * Every input is optional. A field absent because the installation predates
   * it must fall to the weaker state, never throw — an upgraded peer costs the
   * user a disabled button, which is recoverable, rather than a broken row.
   */
  function outboundEvidence(input) {
    const options = input || {};
    const identity = options.identity;
    const peer = options.peer || {};
    if (!nonEmpty(identity)) return CLOSED;

    // Proof. Either the remote node took a delivery from us, or it granted us
    // consent while redeeming — redemption runs on the *issuing* node and
    // cannot return success without granting there, so a redemption we
    // performed is as good as a delivery that landed.
    const shareInfo = options.shareInfo;
    const delivered = Boolean(
      shareInfo
      && Array.isArray(shareInfo.peers)
      && shareInfo.peers.some(entry => entry && entry.identity === identity),
    );
    const everReceived = options.everReceived;
    const receivedBefore = Boolean(everReceived && typeof everReceived.has === 'function'
      && everReceived.has(identity));
    if (delivered || receivedBefore || nonEmpty(peer.admitted_at)) return ADMITTED;

    // No proof, but an act that may have worked silently. An invitation *we*
    // issued that this identity used may have been redeemed with REQ-PAP-150's
    // reciprocity, and a request we submitted may have been approved — neither
    // sends anything back, so this node cannot be told either way.
    const invitations = Array.isArray(options.invitations) ? options.invitations : [];
    const usedOurs = invitations.some(entry =>
      entry && entry.state === 'used' && entry.by === identity);
    if (usedOurs || nonEmpty(peer.asked_at)) return UNTESTED;

    return CLOSED;
  }

  /**
   * People summary for one identity: Connected only when both directions have
   * evidence. Inbound consent alone is not Connected — that is the People/Send
   * contradiction of issue #621.
   *
   * `outbound` is the result of outboundEvidence. `inbound` is whether this
   * node holds a connection record for them (they may send to us).
   */
  function relationshipSummary(input) {
    const outbound = input && input.outbound;
    const personToUser = Boolean(input && input.inbound);
    const userToPerson = outbound === ADMITTED || outbound === UNTESTED;
    if (userToPerson && personToUser) return 'connected';
    if (userToPerson || personToUser) return 'partly-connected';
    return 'remembered';
  }

  return { outboundEvidence, relationshipSummary, ADMITTED, UNTESTED, CLOSED };
});
