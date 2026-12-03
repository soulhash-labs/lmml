//! Package integrity and operator activation signatures.

use super::*;

impl QualificationPackage {
    /// Compute the canonical content hash for this package.
    pub fn content_hash(&self) -> Result<Hash256, SubstrateError> {
        let mut unsigned = self.clone();
        unsigned.package_hash = zero_hash();
        unsigned.input.authorization.signature_hex.clear();
        unsigned.input.authorization.canonical_payload_hash = zero_hash();
        // Activation is signed after package assembly and is therefore an
        // external envelope decision, not part of the package identity.
        unsigned.activation = None;
        unsigned.runtime_signature = None;
        let payload = serde_json::to_vec(&unsigned)
            .map_err(|error| SubstrateError::InvalidApprovalContract(error.to_string()))?;
        Ok(crate::sha256_data(&payload))
    }

    /// Check package-internal consistency, not external trust or launch admission.
    pub fn validate_structure(&self) -> Result<(), SubstrateError> {
        self.validate_package_bindings(false, None)
    }

    /// Legacy inspection-only check. Serving requires externally pinned authority.
    pub fn validate_preflight(&self, require_activation: bool) -> Result<(), SubstrateError> {
        self.validate_preflight_with_anchor(require_activation, None)
    }

    /// Validate the package and, when required, its external activation anchor.
    pub fn validate_preflight_with_anchor(
        &self,
        require_activation: bool,
        activation_anchor: Option<&QualificationActivationAnchor>,
    ) -> Result<(), SubstrateError> {
        if require_activation {
            return Err(SubstrateError::InvalidApprovalContract(
                "externally pinned preflight authority is required; use validate_preflight_with_authority".into(),
            ));
        }
        self.validate_package_bindings(false, activation_anchor)
    }

    pub(super) fn validate_package_bindings(
        &self,
        require_activation: bool,
        activation_anchor: Option<&QualificationActivationAnchor>,
    ) -> Result<(), SubstrateError> {
        if self.schema_version != crate::SCHEMA_VERSION
            || self.package_id.trim().is_empty()
            || self.package_hash == zero_hash()
            || self.trust_root_id.trim().is_empty()
            || self.trust_root_fingerprint == zero_hash()
            || self.authorization_anchor_hash == zero_hash()
            || self.revocation_anchor_hash == zero_hash()
            || self.activation_anchor_hash == zero_hash()
            || self.trust_root_fingerprint
                != crate::sha256_data(self.input.trust_root.public_key_hex.as_bytes())
            || self.trust_root_id != self.input.trust_root.key_id
            || self.package_hash != self.content_hash()?
        {
            return Err(SubstrateError::InvalidApprovalContract(
                "qualification package identity is invalid".into(),
            ));
        }
        validate_approval_trust_root(&self.operator_trust_root)?;
        if self.operator_trust_root.key_id == self.input.trust_root.key_id
            || self.operator_trust_root.public_key_hex == self.input.trust_root.public_key_hex
        {
            return Err(SubstrateError::InvalidApprovalContract(
                "operator and runtime trust roots must be distinct".into(),
            ));
        }
        if self.cmio_policy.policy_id.trim().is_empty()
            || self.cmio_policy.policy_hash == zero_hash()
        {
            return Err(SubstrateError::InvalidApprovalContract(
                "CMIO policy identity is incomplete".into(),
            ));
        }
        crate::validate_qualification_time_policy(&self.trusted_time_policy)?;
        if let Some(binding) = &self.input.authorization.cmio {
            let Some(cmio_root) = &self.cmio_trust_root else {
                return Err(SubstrateError::InvalidApprovalContract(
                    "CMIO trust root is required for a CMIO binding".into(),
                ));
            };
            crate::verify_qualification_cmio_binding(binding, cmio_root)?;
        }
        validate_qualification_inputs(&self.input)?;
        match (&self.activation, require_activation) {
            (None, true) => Err(SubstrateError::InvalidApprovalContract(
                "operator activation is required".into(),
            )),
            (Some(activation), _) => {
                if activation.activation_id.trim().is_empty()
                    || activation.operator_id.trim().is_empty()
                    || activation.activated_at.trim().is_empty()
                    || activation.time_source != self.trusted_time_policy.time_source
                    || activation.package_hash != self.package_hash
                    || activation.authorization_id != self.input.authorization.authorization_id
                    || activation.authorization_sequence != self.input.authorization.sequence
                    || activation.activation_sequence == 0
                    || activation.signing_key_id != self.operator_trust_root.key_id
                    || activation.signing_scope != "operator-activation"
                    || activation.public_key_fingerprint
                        != crate::sha256_data(self.operator_trust_root.public_key_hex.as_bytes())
                    || activation.trust_root_epoch != self.operator_trust_root.key_epoch
                    || activation.revocation_state_hash == zero_hash()
                    || activation.signing_algorithm != "ed25519"
                    || activation.signature_hex.trim().is_empty()
                {
                    return Err(SubstrateError::InvalidApprovalContract(
                        "operator activation does not match qualification package".into(),
                    ));
                }
                verify_qualification_operator_activation(
                    activation,
                    self,
                    &self.operator_trust_root,
                )?;
                validate_qualification_activation_time(
                    &self.trusted_time_policy,
                    &self.input.authorization.issued_at,
                    &activation.activated_at,
                    time::OffsetDateTime::now_utc(),
                )?;
                if require_activation {
                    let Some(anchor) = activation_anchor else {
                        return Err(SubstrateError::ApprovalRollback(
                            "activation anchor is required".into(),
                        ));
                    };
                    validate_qualification_activation_anchor(anchor, self)?;
                }
                Ok(())
            }
            (None, false) => Ok(()),
        }
    }
}

/// Sign the operator activation using the protected Ed25519 key reference.
pub fn sign_qualification_operator_activation(
    activation: &mut QualificationOperatorActivation,
    trust_root: &ApprovalTrustRoot,
    pkcs8_private_key: &[u8],
) -> Result<(), SubstrateError> {
    validate_approval_trust_root(trust_root)?;
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8_private_key)
        .map_err(|_| SubstrateError::InvalidApprovalContract("invalid signing key".into()))?;
    let public_key = pair.public_key().as_ref();
    let fingerprint = crate::sha256_data(activation_hex_encode(public_key).as_bytes());
    let expected = crate::sha256_data(trust_root.public_key_hex.as_bytes());
    if fingerprint != expected {
        return Err(SubstrateError::ApprovalSignatureInvalid);
    }
    activation.signing_key_id = trust_root.key_id.clone();
    activation.signing_scope = "operator-activation".into();
    activation.public_key_fingerprint = expected;
    activation.trust_root_epoch = trust_root.key_epoch;
    activation.signing_algorithm = "ed25519".into();
    activation.signature_hex.clear();
    activation.signature_hex = activation_hex_encode(
        pair.sign(&operator_activation_payload(activation)?)
            .as_ref(),
    );
    Ok(())
}

/// Verify an operator activation against the package trust root.
pub fn verify_qualification_operator_activation(
    activation: &QualificationOperatorActivation,
    package: &QualificationPackage,
    trust_root: &ApprovalTrustRoot,
) -> Result<(), SubstrateError> {
    validate_approval_trust_root(trust_root)?;
    if activation.signing_key_id != trust_root.key_id
        || activation.signing_scope != "operator-activation"
        || activation.public_key_fingerprint
            != crate::sha256_data(trust_root.public_key_hex.as_bytes())
        || activation.trust_root_epoch != trust_root.key_epoch
        || activation.package_hash != package.package_hash
        || activation.authorization_id != package.input.authorization.authorization_id
        || activation.authorization_sequence != package.input.authorization.sequence
        || activation.revocation_state_hash == zero_hash()
        || activation.signature_hex.is_empty()
    {
        return Err(SubstrateError::ApprovalSignatureInvalid);
    }
    let public_key = activation_hex_decode(&trust_root.public_key_hex)?;
    let signature = activation_hex_decode(&activation.signature_hex)?;
    UnparsedPublicKey::new(&ED25519, public_key)
        .verify(&operator_activation_payload(activation)?, &signature)
        .map_err(|_| SubstrateError::ApprovalSignatureInvalid)
}

fn activation_hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

fn activation_hex_decode(value: &str) -> Result<Vec<u8>, SubstrateError> {
    if !value.len().is_multiple_of(2) {
        return Err(SubstrateError::InvalidApprovalContract(
            "activation signature is not valid hexadecimal".into(),
        ));
    }
    (0..value.len())
        .step_by(2)
        .map(|index| {
            u8::from_str_radix(&value[index..index + 2], 16).map_err(|_| {
                SubstrateError::InvalidApprovalContract(
                    "activation signature is not valid hexadecimal".into(),
                )
            })
        })
        .collect()
}

pub(super) fn operator_activation_payload(
    activation: &QualificationOperatorActivation,
) -> Result<Vec<u8>, SubstrateError> {
    let mut unsigned = activation.clone();
    unsigned.signature_hex.clear();
    let mut payload = b"LMML/QUALIFICATION-ACTIVATION/v1".to_vec();
    payload.extend(
        serde_json::to_vec(&unsigned)
            .map_err(|error| SubstrateError::InvalidApprovalContract(error.to_string()))?,
    );
    Ok(payload)
}
