use std::cmp::Ordering;

use crate::v1::{
    UpdateCheck, UpdateDecision,
    update_decision::{Outcome, StopReason},
};

// Compare components numerically. Each accepted version also has exactly
// one spelling when the host constructs an installer file name.
pub fn version(text: &str) -> Option<[u16; 3]> {
    let mut parts = text.split('.');
    let mut numbers = [0; 3];
    for number in &mut numbers {
        let part = parts.next()?;
        if (part.len() > 1 && part.starts_with('0')) || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *number = part.parse().ok()?;
    }
    parts.next().is_none().then_some(numbers)
}

impl UpdateCheck {
    #[must_use]
    pub fn decide(self) -> UpdateDecision {
        UpdateDecision {
            outcome: Some(
                self.evaluate()
                    .unwrap_or_else(|r| Outcome::Stopped(r.into())),
            ),
        }
    }

    fn evaluate(self) -> Result<Outcome, StopReason> {
        use StopReason::*;
        let installed = version(&self.installed_version)
            .filter(|_| !self.package_id.is_empty())
            .ok_or(InvalidInstallation)?;
        let latest = self.latest.ok_or(InvalidManifest)?;
        if latest.format_version != 1 || latest.package_id.is_empty() {
            return Err(InvalidManifest);
        }
        if latest.package_id != self.package_id {
            return Err(DifferentPackage);
        }
        let expected = latest.installer.as_ref().ok_or(InvalidManifest)?;
        if expected.size_bytes == 0 || expected.sha256.len() != 32 {
            return Err(InvalidManifest);
        }
        match version(&latest.version)
            .ok_or(InvalidManifest)?
            .cmp(&installed)
        {
            Ordering::Less => return Err(Older),
            Ordering::Equal => return Err(Current),
            Ordering::Greater => {}
        }
        let Some(staged) = self.staged else {
            return Ok(Outcome::Available(latest));
        };
        if staged.approved.as_ref() != Some(&latest) {
            return Err(OfferChanged);
        }
        if staged.local.as_ref() != Some(expected) {
            return Err(FileMismatch);
        }
        Ok(Outcome::Verified(latest))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v1::{InstallerDigest, StagedUpdate, UpdateManifest};
    use prost::Message;

    fn offer() -> UpdateManifest {
        UpdateManifest {
            format_version: 1,
            notes: vec![],
            package_id: "Drift.Windows.x64".into(),
            version: "0.10.0".into(),
            previous_notes: None,
            installer: Some(InstallerDigest {
                size_bytes: 12345,
                sha256: vec![0xab; 32],
            }),
        }
    }

    fn check(latest: UpdateManifest, staged: Option<StagedUpdate>) -> Outcome {
        let input = UpdateCheck {
            package_id: "Drift.Windows.x64".into(),
            installed_version: "0.9.9".into(),
            latest: Some(latest),
            staged,
        };
        let decision = UpdateCheck::decode(&*input.encode_to_vec())
            .unwrap()
            .decide();
        decision.outcome.unwrap()
    }

    #[test]
    fn only_a_newer_compatible_release_can_be_offered() {
        use StopReason::*;
        assert_eq!(check(offer(), None), Outcome::Available(offer()));
        for (text, reason) in [
            ("0.9.9", Current),
            ("0.9.8", Older),
            ("0.10", InvalidManifest),
            ("0.010.0", InvalidManifest),
            ("0.+10.0", InvalidManifest),
            ("0.10.0-rc1", InvalidManifest),
            ("0.10.0.1", InvalidManifest),
            ("0.65536.0", InvalidManifest),
            ("0.10.0/other", InvalidManifest),
        ] {
            let mut latest = offer();
            latest.version = text.into();
            assert_eq!(
                check(latest, None),
                Outcome::Stopped(reason.into()),
                "{text}"
            );
        }
        let mut latest = offer();
        latest.package_id = "another".into();
        assert_eq!(
            check(latest, None),
            Outcome::Stopped(DifferentPackage.into())
        );
        let mut latest = offer();
        latest.format_version = 2;
        assert_eq!(
            check(latest, None),
            Outcome::Stopped(InvalidManifest.into())
        );
        let mut latest = offer();
        latest.installer.as_mut().unwrap().sha256.pop();
        assert_eq!(
            check(latest, None),
            Outcome::Stopped(InvalidManifest.into())
        );
    }

    #[test]
    fn approval_is_bound_to_the_whole_offer_and_the_local_bytes() {
        let staged = StagedUpdate {
            approved: Some(offer()),
            local: offer().installer,
        };
        assert_eq!(
            check(offer(), Some(staged.clone())),
            Outcome::Verified(offer())
        );

        // Even a replacement published under the same version needs new consent.
        let mut replaced = offer();
        replaced.installer.as_mut().unwrap().sha256[0] ^= 1;
        let changed = StagedUpdate {
            local: replaced.installer.clone(),
            ..staged.clone()
        };
        assert_eq!(
            check(replaced, Some(changed)),
            Outcome::Stopped(StopReason::OfferChanged.into())
        );
        let mut corrupt = staged.clone();
        corrupt.local.as_mut().unwrap().sha256[0] ^= 1;
        let mut truncated = staged;
        truncated.local.as_mut().unwrap().size_bytes -= 1;
        for copy in [corrupt, truncated] {
            assert_eq!(
                check(offer(), Some(copy)),
                Outcome::Stopped(StopReason::FileMismatch.into())
            );
        }
    }
}
