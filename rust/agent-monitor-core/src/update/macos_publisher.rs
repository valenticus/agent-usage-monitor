//! Independent production publisher policy for macOS self-updates (F9.6-E M2).
//!
//! The only source of trust for "who may publish Agent Usage Monitor" is the
//! compiled-in [`PRODUCTION_PUBLISHERS`] list below. Nothing here reads
//! settings, the environment, the command line or any user-writable marker.
//! The list is intentionally EMPTY until the project owner approves a real
//! Developer ID identity (see `docs/f9-6-macos-plan.md`, "Approving the
//! production publisher identity"): with no approved publisher every check
//! fails closed and macOS updates cannot be enabled or installed.
//!
//! The module is pure (no Apple API) so its semantics are tested on every
//! platform. The Security.framework signature validation lives in the UI
//! crate and always evaluates the *canonical* requirement produced here, never
//! requirement text supplied by settings or by the caller.

use super::macos_consent::AUM_MACOS_BUNDLE_ID;

/// One approved publisher identity: the signed identifier and the Apple Team
/// ID of the Developer ID Application certificate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApprovedPublisher {
    pub bundle_id: &'static str,
    pub team_id: &'static str,
}

/// Approved production publishers. EMPTY on purpose: no Team ID has been
/// approved by the owner, and none may be invented or derived at run time.
pub const PRODUCTION_PUBLISHERS: &[ApprovedPublisher] = &[];

/// Developer ID Certification Authority marker (intermediate certificate).
const OID_DEVELOPER_ID_CA: &str = "field.1.2.840.113635.100.6.2.6";
/// Developer ID Application marker (leaf certificate).
const OID_DEVELOPER_ID_APPLICATION: &str = "field.1.2.840.113635.100.6.1.13";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublisherError {
    /// The compiled policy has no approved publisher: fail closed.
    NoApprovedPublisher,
    /// The signing identity (bundle id or Team ID) is not an approved publisher.
    UnapprovedPublisher,
    /// The requirement text is not exactly the approved Developer ID shape.
    RequirementMismatch,
}

impl std::fmt::Display for PublisherError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NoApprovedPublisher => "no production publisher identity is approved",
            Self::UnapprovedPublisher => "signing identity is not an approved publisher",
            Self::RequirementMismatch => {
                "signing requirement is not the approved Developer ID form"
            }
        })
    }
}

impl std::error::Error for PublisherError {}

fn is_team_id(value: &str) -> bool {
    value.len() == 10
        && value
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
}

fn entry_is_well_formed(entry: &ApprovedPublisher) -> bool {
    entry.bundle_id == AUM_MACOS_BUNDLE_ID && is_team_id(entry.team_id)
}

/// The one requirement the updater evaluates for an approved publisher. It is
/// built from the compiled policy values only.
pub fn canonical_requirement(bundle_id: &str, team_id: &str) -> String {
    format!(
        "anchor apple generic and identifier \"{bundle_id}\" and certificate 1[{OID_DEVELOPER_ID_CA}] exists and certificate leaf[{OID_DEVELOPER_ID_APPLICATION}] exists and certificate leaf[subject.OU] = \"{team_id}\""
    )
}

/// Approves `(bundle_id, team_id, requirement_text)` against `policy` and
/// returns the canonical requirement to evaluate with Security.framework.
pub fn approve_in(
    policy: &[ApprovedPublisher],
    bundle_id: &str,
    team_id: &str,
    requirement_text: &str,
) -> Result<String, PublisherError> {
    let mut usable = policy.iter().filter(|entry| entry_is_well_formed(entry));
    if usable.clone().next().is_none() {
        return Err(PublisherError::NoApprovedPublisher);
    }
    if !usable.any(|entry| entry.bundle_id == bundle_id && entry.team_id == team_id) {
        return Err(PublisherError::UnapprovedPublisher);
    }
    if !requirement_matches(requirement_text, bundle_id, team_id) {
        return Err(PublisherError::RequirementMismatch);
    }
    Ok(canonical_requirement(bundle_id, team_id))
}

/// Approves against the compiled production policy.
pub fn approve_production(
    bundle_id: &str,
    team_id: &str,
    requirement_text: &str,
) -> Result<String, PublisherError> {
    approve_in(PRODUCTION_PUBLISHERS, bundle_id, team_id, requirement_text)
}

/// Semantic check of a requirement string: it must be a pure conjunction of
/// exactly the clauses of the approved Developer ID shape, each present once,
/// in any order, for exactly this identifier and Team ID. Any other clause
/// (alternatives, negation, grouping, extra or missing anchors, other
/// certificate fields, other identities) is rejected. Quoting of values and
/// `/* ... */` comments as printed by `SecRequirementCopyString` are accepted.
pub fn requirement_matches(text: &str, bundle_id: &str, team_id: &str) -> bool {
    let Some(stripped) = strip_comments(text) else {
        return false;
    };
    let Some(clauses) = split_conjunction(&stripped) else {
        return false;
    };
    let (mut anchor, mut ident, mut ou, mut ca, mut leaf) = (0, 0, 0, 0, 0);
    for clause in &clauses {
        let clause = clause.split_whitespace().collect::<Vec<_>>().join(" ");
        if clause == "anchor apple generic" {
            anchor += 1;
        } else if value_clause(&clause, "identifier ") == Some(bundle_id) {
            ident += 1;
        } else if value_clause(&clause, "certificate leaf[subject.OU] = ") == Some(team_id) {
            ou += 1;
        } else if clause_is_exists(&clause, &format!("certificate 1[{OID_DEVELOPER_ID_CA}]")) {
            ca += 1;
        } else if clause_is_exists(
            &clause,
            &format!("certificate leaf[{OID_DEVELOPER_ID_APPLICATION}]"),
        ) {
            leaf += 1;
        } else {
            return false;
        }
    }
    is_team_id(team_id) && [anchor, ident, ou, ca, leaf] == [1, 1, 1, 1, 1]
}

fn clause_is_exists(clause: &str, head: &str) -> bool {
    clause == head
        || clause
            .strip_prefix(head)
            .is_some_and(|rest| rest == " exists")
}

/// Returns the (optionally double-quoted) value after `prefix`, if the clause
/// is exactly `prefix value`.
fn value_clause<'a>(clause: &'a str, prefix: &str) -> Option<&'a str> {
    let value = clause.strip_prefix(prefix)?;
    let value = match value.strip_prefix('"') {
        Some(inner) => inner.strip_suffix('"')?,
        None => value,
    };
    let plain = !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'));
    plain.then_some(value)
}

fn strip_comments(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        let end = rest[start + 2..].find("*/")?;
        out.push(' ');
        rest = &rest[start + 2 + end + 2..];
    }
    if rest.contains("*/") {
        return None;
    }
    out.push_str(rest);
    Some(out)
}

/// Splits on top-level ` and ` outside double quotes. Backslashes, unbalanced
/// quotes and any control character reject the whole text.
fn split_conjunction(text: &str) -> Option<Vec<String>> {
    if text.contains('\\') || text.chars().any(|c| c.is_control() && !c.is_whitespace()) {
        return None;
    }
    let mut clauses = Vec::new();
    let mut current = String::new();
    let mut in_quote = false;
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        if byte == b'"' {
            in_quote = !in_quote;
        }
        if !in_quote && text[i..].starts_with(" and ") {
            clauses.push(std::mem::take(&mut current));
            i += " and ".len();
            continue;
        }
        let ch = text[i..].chars().next()?;
        current.push(ch);
        i += ch.len_utf8();
    }
    if in_quote {
        return None;
    }
    clauses.push(current);
    clauses
        .iter()
        .all(|c| !c.trim().is_empty())
        .then_some(clauses)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEAM: &str = "ABCDE12345";
    const POLICY: &[ApprovedPublisher] = &[ApprovedPublisher {
        bundle_id: AUM_MACOS_BUNDLE_ID,
        team_id: TEAM,
    }];

    fn system_style(team: &str) -> String {
        format!(
            "identifier \"{AUM_MACOS_BUNDLE_ID}\" and anchor apple generic and certificate 1[{OID_DEVELOPER_ID_CA}] /* exists */ and certificate leaf[{OID_DEVELOPER_ID_APPLICATION}] /* exists */ and certificate leaf[subject.OU] = {team}"
        )
    }

    #[test]
    fn empty_production_policy_rejects_everything() {
        assert!(PRODUCTION_PUBLISHERS.is_empty());
        let shaped = canonical_requirement(AUM_MACOS_BUNDLE_ID, TEAM);
        assert_eq!(
            approve_production(AUM_MACOS_BUNDLE_ID, TEAM, &shaped),
            Err(PublisherError::NoApprovedPublisher)
        );
        assert_eq!(
            approve_in(&[], AUM_MACOS_BUNDLE_ID, TEAM, &shaped),
            Err(PublisherError::NoApprovedPublisher)
        );
        assert_eq!(
            approve_production("", "", ""),
            Err(PublisherError::NoApprovedPublisher)
        );
    }

    #[test]
    fn malformed_policy_entries_never_approve() {
        let bad = [
            ApprovedPublisher {
                bundle_id: AUM_MACOS_BUNDLE_ID,
                team_id: "short",
            },
            ApprovedPublisher {
                bundle_id: "com.other.app",
                team_id: TEAM,
            },
            ApprovedPublisher {
                bundle_id: AUM_MACOS_BUNDLE_ID,
                team_id: "abcde12345",
            },
        ];
        let req = canonical_requirement(AUM_MACOS_BUNDLE_ID, TEAM);
        assert_eq!(
            approve_in(&bad, AUM_MACOS_BUNDLE_ID, TEAM, &req),
            Err(PublisherError::NoApprovedPublisher)
        );
    }

    #[test]
    fn approved_publisher_yields_canonical_requirement() {
        let canonical = canonical_requirement(AUM_MACOS_BUNDLE_ID, TEAM);
        assert_eq!(
            approve_in(POLICY, AUM_MACOS_BUNDLE_ID, TEAM, &canonical).as_deref(),
            Ok(canonical.as_str())
        );
        // The form printed by SecRequirementCopyString is accepted, but the
        // result is always the canonical text, never the caller's.
        assert_eq!(
            approve_in(POLICY, AUM_MACOS_BUNDLE_ID, TEAM, &system_style(TEAM)).as_deref(),
            Ok(canonical.as_str())
        );
        assert_eq!(
            approve_in(
                POLICY,
                AUM_MACOS_BUNDLE_ID,
                TEAM,
                &system_style(&format!("\"{TEAM}\""))
            )
            .as_deref(),
            Ok(canonical.as_str())
        );
    }

    #[test]
    fn wrong_publisher_is_refused() {
        let other_team = "ZZZZZ99999";
        let req = canonical_requirement(AUM_MACOS_BUNDLE_ID, other_team);
        assert_eq!(
            approve_in(POLICY, AUM_MACOS_BUNDLE_ID, other_team, &req),
            Err(PublisherError::UnapprovedPublisher)
        );
        let req = canonical_requirement("com.valenticus.wrong", TEAM);
        assert_eq!(
            approve_in(POLICY, "com.valenticus.wrong", TEAM, &req),
            Err(PublisherError::UnapprovedPublisher)
        );
        // Requirement naming another team than the claimed (approved) one.
        let mismatched = canonical_requirement(AUM_MACOS_BUNDLE_ID, other_team);
        assert_eq!(
            approve_in(POLICY, AUM_MACOS_BUNDLE_ID, TEAM, &mismatched),
            Err(PublisherError::RequirementMismatch)
        );
    }

    #[test]
    fn requirement_semantics_are_strict() {
        let good = canonical_requirement(AUM_MACOS_BUNDLE_ID, TEAM);
        assert!(requirement_matches(&good, AUM_MACOS_BUNDLE_ID, TEAM));
        let cases = [
            // ad-hoc / identifier-only
            format!("identifier \"{AUM_MACOS_BUNDLE_ID}\""),
            // alternatives and negation
            format!("{good} or anchor apple"),
            format!("{good} and not identifier \"x\""),
            format!(
                "anchor apple generic and identifier \"{AUM_MACOS_BUNDLE_ID}\" or certificate leaf[subject.OU] = \"{TEAM}\""
            ),
            format!("({good})"),
            // extra clause
            format!("{good} and info[CFBundleVersion] >= \"1\""),
            // duplicated clause
            format!("{good} and anchor apple generic"),
            // missing OID clauses / Team clause / anchor
            format!(
                "anchor apple generic and identifier \"{AUM_MACOS_BUNDLE_ID}\" and certificate leaf[subject.OU] = \"{TEAM}\""
            ),
            format!(
                "identifier \"{AUM_MACOS_BUNDLE_ID}\" and certificate 1[{OID_DEVELOPER_ID_CA}] exists and certificate leaf[{OID_DEVELOPER_ID_APPLICATION}] exists and certificate leaf[subject.OU] = \"{TEAM}\""
            ),
            // anchor apple (not generic)
            good.replace("anchor apple generic", "anchor apple"),
            // substring tricks
            good.replace(&format!("\"{TEAM}\""), &format!("\"{TEAM}X\"")),
            good.replace(AUM_MACOS_BUNDLE_ID, &format!("{AUM_MACOS_BUNDLE_ID}.evil")),
            // hidden clause in a comment is dropped, but unterminated comment is refused
            format!("{good} /* unterminated"),
            // quote / escape abuse
            format!("{good} and identifier \"a\\\" and \""),
            String::new(),
            "true".into(),
        ];
        for text in cases {
            assert!(
                !requirement_matches(&text, AUM_MACOS_BUNDLE_ID, TEAM),
                "must be refused: {text}"
            );
        }
        assert!(!requirement_matches(
            &good,
            AUM_MACOS_BUNDLE_ID,
            "ZZZZZ99999"
        ));
        assert!(!requirement_matches(&good, "com.valenticus.wrong", TEAM));
        // A comment cannot smuggle a clause in or out.
        let commented = format!("{good} /* and anchor apple */");
        assert!(requirement_matches(&commented, AUM_MACOS_BUNDLE_ID, TEAM));
    }

    #[test]
    fn missing_or_empty_signature_facts_are_refused() {
        assert_eq!(
            approve_in(POLICY, "", "", ""),
            Err(PublisherError::UnapprovedPublisher)
        );
        assert_eq!(
            approve_in(POLICY, AUM_MACOS_BUNDLE_ID, TEAM, ""),
            Err(PublisherError::RequirementMismatch)
        );
        assert_eq!(
            approve_in(POLICY, AUM_MACOS_BUNDLE_ID, "", "anchor apple generic"),
            Err(PublisherError::UnapprovedPublisher)
        );
    }
}
