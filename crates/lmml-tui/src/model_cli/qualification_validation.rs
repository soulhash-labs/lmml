//! Static preflight joins independently provisioned authority and local evidence.
//!
//! Neither JSON input is trusted merely because it accompanies a package. The
//! operator must provision these files from the protected authority and CMIO
//! stores. This module has no network, hardware-probe, or subprocess dependency.

use std::path::Path;

use lmml_substrate::{
    QualificationActivationAnchor, QualificationPackage, QualificationPreflightAuthority,
    QualificationStaticEvidence,
};

/// Verify independently pinned authority, snapshot bytes, and current admission.
pub(super) fn verify(
    package: &QualificationPackage,
    authority_path: &Path,
    evidence_path: &Path,
    require_activation: bool,
    anchor: Option<&QualificationActivationAnchor>,
) -> Result<(), String> {
    let authority: QualificationPreflightAuthority = super::read_json(authority_path)?;
    let evidence: QualificationStaticEvidence = super::read_json(evidence_path)?;
    package
        .validate_preflight_with_authority(&authority, require_activation, anchor)
        .map_err(|error| error.to_string())?;
    if evidence.cmio.as_ref().map(|current| &current.trust_root) != authority.cmio_root.as_ref() {
        return Err("current CMIO evidence does not match the independently pinned signer".into());
    }
    lmml_substrate::verify_qualification_static_evidence(
        &package.input.authorization,
        &package.input.snapshot,
        &package.input.loader_closure,
        &evidence,
        time::OffsetDateTime::now_utc(),
    )
    .map_err(|error| error.to_string())
}
