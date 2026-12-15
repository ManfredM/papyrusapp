//! Outbound evidence and People relationship, computed behind the API
//! (DET-PAP-136, REQ-PAP-154, issue #621).
//!
//! The browser displays these fields. It does not recompute them.

use std::collections::HashSet;

use serde::Serialize;

use crate::consent::InvitationState;
use crate::p2p::PeerInfo;
use crate::shares::ShareRecord;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OutboundState {
    Admitted,
    Untested,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Relationship {
    Connected,
    PartlyConnected,
    Remembered,
}

pub fn delivered_identities(records: &[ShareRecord]) -> HashSet<String> {
    records
        .iter()
        .filter_map(|record| record.peer.clone())
        .filter(|identity| !identity.is_empty())
        .collect()
}

pub fn used_invitation_identities<I>(states: I) -> HashSet<String>
where
    I: IntoIterator<Item = InvitationState>,
{
    states
        .into_iter()
        .filter_map(|state| match state {
            InvitationState::Used { by, .. } if !by.is_empty() => Some(by),
            _ => None,
        })
        .collect()
}

pub fn outbound_state(
    identity: &str,
    peer: &PeerInfo,
    delivered: &HashSet<String>,
    used_ours: &HashSet<String>,
) -> OutboundState {
    if identity.is_empty() {
        return OutboundState::Closed;
    }
    if delivered.contains(identity) || non_empty(peer.admitted_at.as_deref()) {
        return OutboundState::Admitted;
    }
    if used_ours.contains(identity) || non_empty(peer.asked_at.as_deref()) {
        return OutboundState::Untested;
    }
    OutboundState::Closed
}

pub fn relationship(outbound: OutboundState, inbound: bool) -> Relationship {
    let user_to_person = matches!(outbound, OutboundState::Admitted | OutboundState::Untested);
    if user_to_person && inbound {
        Relationship::Connected
    } else if user_to_person || inbound {
        Relationship::PartlyConnected
    } else {
        Relationship::Remembered
    }
}

fn non_empty(value: Option<&str>) -> bool {
    value.map(|text| !text.is_empty()).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(identity: &str, admitted_at: Option<&str>, asked_at: Option<&str>) -> PeerInfo {
        PeerInfo {
            identity: identity.to_string(),
            endpoint: String::new(),
            label: String::new(),
            first_seen: String::new(),
            last_seen: String::new(),
            admitted_at: admitted_at.map(str::to_string),
            asked_at: asked_at.map(str::to_string),
            paths: Vec::new(),
            send_suspended: false,
            xwing_public_key_b64u: None,
        }
    }

    const ID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const OTHER: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn empty_sets() -> (HashSet<String>, HashSet<String>) {
        (HashSet::new(), HashSet::new())
    }

    #[test]
    fn ut_pap_168_a_landed_delivery_or_redemption_is_admitted() {
        // CONFORMANCE: REQ-PAP-154 / UT-PAP-168
        // COUNTEREXAMPLE: a landed delivery or admitted_at stamp still
        // reports closed, so Send withholds a person this node has already
        // reached.
        let (mut delivered, used) = empty_sets();
        delivered.insert(ID.to_string());
        assert_eq!(
            outbound_state(ID, &peer(ID, None, None), &delivered, &used),
            OutboundState::Admitted
        );
        let (delivered, used) = empty_sets();
        assert_eq!(
            outbound_state(
                ID,
                &peer(ID, Some("2026-07-28T10:00:00Z"), None),
                &delivered,
                &used
            ),
            OutboundState::Admitted
        );
    }

    #[test]
    fn ut_pap_168_a_silent_act_is_untested() {
        let (delivered, mut used) = empty_sets();
        used.insert(ID.to_string());
        assert_eq!(
            outbound_state(ID, &peer(ID, None, None), &delivered, &used),
            OutboundState::Untested
        );
        let (delivered, used) = empty_sets();
        assert_eq!(
            outbound_state(
                ID,
                &peer(ID, None, Some("2026-07-28T10:00:00Z")),
                &delivered,
                &used
            ),
            OutboundState::Untested
        );
    }

    #[test]
    fn ut_pap_168_somebody_else_using_an_invitation_opens_nothing() {
        let (delivered, mut used) = empty_sets();
        used.insert(OTHER.to_string());
        assert_eq!(
            outbound_state(ID, &peer(ID, None, None), &delivered, &used),
            OutboundState::Closed
        );
    }

    #[test]
    fn ut_pap_168_missing_fields_degrade_to_closed() {
        let (delivered, used) = empty_sets();
        assert_eq!(
            outbound_state(ID, &peer(ID, None, None), &delivered, &used),
            OutboundState::Closed
        );
        assert_eq!(
            outbound_state("", &peer("", None, None), &delivered, &used),
            OutboundState::Closed
        );
        assert_eq!(
            outbound_state(ID, &peer(ID, Some(""), Some("")), &delivered, &used),
            OutboundState::Closed
        );
    }

    #[test]
    fn ut_pap_168_admitted_outranks_untested() {
        let (mut delivered, mut used) = empty_sets();
        delivered.insert(ID.to_string());
        used.insert(ID.to_string());
        assert_eq!(
            outbound_state(ID, &peer(ID, None, Some("x")), &delivered, &used),
            OutboundState::Admitted
        );
    }

    #[test]
    fn ut_pap_344_connected_requires_both_directions() {
        // CONFORMANCE: REQ-PAP-154 / UT-PAP-344
        // COUNTEREXAMPLE: inbound consent alone is Connected while Send is closed.
        assert_eq!(
            relationship(OutboundState::Admitted, true),
            Relationship::Connected
        );
        assert_eq!(
            relationship(OutboundState::Untested, true),
            Relationship::Connected
        );
        assert_eq!(
            relationship(OutboundState::Closed, true),
            Relationship::PartlyConnected
        );
        assert_eq!(
            relationship(OutboundState::Admitted, false),
            Relationship::PartlyConnected
        );
        assert_eq!(
            relationship(OutboundState::Closed, false),
            Relationship::Remembered
        );
        assert_eq!(
            serde_json::to_value(OutboundState::Admitted).unwrap(),
            serde_json::json!("admitted")
        );
        assert_eq!(
            serde_json::to_value(OutboundState::Untested).unwrap(),
            serde_json::json!("untested")
        );
        assert_eq!(
            serde_json::to_value(OutboundState::Closed).unwrap(),
            serde_json::json!("closed")
        );
        assert_eq!(
            serde_json::to_value(Relationship::Connected).unwrap(),
            serde_json::json!("connected")
        );
        assert_eq!(
            serde_json::to_value(Relationship::PartlyConnected).unwrap(),
            serde_json::json!("partly-connected")
        );
        assert_eq!(
            serde_json::to_value(Relationship::Remembered).unwrap(),
            serde_json::json!("remembered")
        );
    }
}
