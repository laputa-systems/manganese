use std::borrow::Cow;

use crate::jwk::{JsonType, JwkKeyType};

/// The key-derivation algorithms, whose keys cannot be exported.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KdfAlgorithm {
    Hkdf,
    Pbkdf2,
}

impl KdfAlgorithm {
    pub fn name(self) -> &'static str {
        match self { Self::Hkdf => "HKDF", Self::Pbkdf2 => "PBKDF2" }
    }
}

/// A Web Crypto rejection, one variant per distinct name and message that Chromium produces.
///
/// Messages omit the `Failed to execute ...` prefix that a script binding adds to
/// exceptions thrown before the promise is created.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Error {
    /// A `DataError` without a message.
    Data,
    /// An `OperationError` without a message.
    Operation,
    QuotaExceeded { length: usize },
    InvalidKeyFormat(String),
    InvalidKeyUsages,
    KeyDataNotBufferSource,
    KeyDataNotJwk,
    KdfExport(KdfAlgorithm),
    UsagesNotPermitted,
    EmptyUsages,
    UsageNotPermitted,
    AlgorithmMismatch,
    NotExtractable,
    UnexpectedKeyType,
    UnsupportedImportFormat,
    UnsupportedExportFormat,
    PublicKeyOfSymmetricKey,
    PublicKeyOfPublicKey,
    ExtractableKdfKey,
    JwkNotDictionary,
    JwkMemberMissing(&'static str),
    JwkMemberWrongType { member: &'static str, expected: JsonType },
    JwkKeyOpWrongType { index: usize },
    JwkBase64(&'static str),
    JwkExtInconsistent,
    JwkAlgorithmInconsistent,
    JwkUnrecognizedUse,
    JwkUseInconsistent,
    JwkKeyOpsInconsistent,
    JwkUseAndKeyOpsInconsistent,
    JwkUnexpectedKty(JwkKeyType),
    JwkIncorrectKeyLength,
    JwkEmptyInteger(&'static str),
    JwkIntegerLeadingZero(&'static str),
    JwkDuplicateKeyOps,
    JwkIncorrectCurve,
    JwkOctetStringLength { member: &'static str, expected: usize, actual: usize },
    AesImportKeyLength,
    AesKeyLength,
    Aes192Unsupported,
    AesCbcIvLength,
    AesCtrCounterLength,
    AesCtrCounterBits,
    AesCtrInputTooLong,
    AesGcmTagLength,
    AesKwDataLength,
    ChaCha20KeyLength,
    ChaCha20IvLength,
    ChaCha20TagLength,
    DataTooSmall,
    HmacEmptyKey,
    HmacImportLength,
    HmacGenerateLengthZero,
    HmacDerivedLengthZero,
    RsaModulusLength,
    RsaPublicExponent,
    EcIncorrectCurve,
    EcKeyInvalid,
    Ed25519KeyLength,
    X25519KeyLength,
    X25519PeerNotPublic,
    X25519PeerAlgorithm,
    X25519LengthTooLong,
    EcdhPeerNotPublic,
    EcdhPeerAlgorithm,
    EcdhCurveMismatch,
    EcdhLengthTooBig { maximum: usize },
    HkdfLengthTooLong,
    HkdfLengthNotByte,
    HkdfLengthMissing,
    Pbkdf2LengthNotByte,
    Pbkdf2LengthMissing,
    Pbkdf2NoIterations,
}

impl Error {
    /// The `DOMException` name, or `TypeError`.
    pub fn name(&self) -> &'static str {
        use Error::*;
        match self {
            Data | JwkNotDictionary | JwkMemberMissing(_) | JwkMemberWrongType { .. } | JwkKeyOpWrongType { .. }
            | JwkBase64(_) | JwkExtInconsistent | JwkAlgorithmInconsistent | JwkUnrecognizedUse | JwkUseInconsistent
            | JwkKeyOpsInconsistent | JwkUseAndKeyOpsInconsistent | JwkUnexpectedKty(_) | JwkIncorrectKeyLength
            | JwkEmptyInteger(_) | JwkIntegerLeadingZero(_) | JwkDuplicateKeyOps | JwkIncorrectCurve
            | JwkOctetStringLength { .. } | AesImportKeyLength | AesCtrInputTooLong | AesKwDataLength
            | ChaCha20KeyLength | HmacEmptyKey | HmacImportLength | EcIncorrectCurve | EcKeyInvalid
            | Ed25519KeyLength | X25519KeyLength => "DataError",
            Operation | AesKeyLength | Aes192Unsupported | AesCbcIvLength | AesCtrCounterLength | AesCtrCounterBits
            | AesGcmTagLength | ChaCha20IvLength | ChaCha20TagLength | DataTooSmall | HmacGenerateLengthZero
            | RsaModulusLength | RsaPublicExponent | X25519LengthTooLong | EcdhLengthTooBig { .. }
            | HkdfLengthTooLong | HkdfLengthNotByte | HkdfLengthMissing | Pbkdf2LengthNotByte
            | Pbkdf2LengthMissing | Pbkdf2NoIterations => "OperationError",
            UsagesNotPermitted | EmptyUsages | ExtractableKdfKey => "SyntaxError",
            UsageNotPermitted | AlgorithmMismatch | NotExtractable | UnexpectedKeyType | PublicKeyOfPublicKey
            | X25519PeerNotPublic | X25519PeerAlgorithm | EcdhPeerNotPublic | EcdhPeerAlgorithm
            | EcdhCurveMismatch => "InvalidAccessError",
            KdfExport(_) | UnsupportedImportFormat | UnsupportedExportFormat
            | PublicKeyOfSymmetricKey => "NotSupportedError",
            InvalidKeyFormat(_) | InvalidKeyUsages | KeyDataNotBufferSource | KeyDataNotJwk
            | HmacDerivedLengthZero => "TypeError",
            QuotaExceeded { .. } => "QuotaExceededError",
        }
    }

    pub fn message(&self) -> Cow<'static, str> {
        use Error::*;
        let text = match self {
            Data | Operation => "",
            QuotaExceeded { length } => return format!("The ArrayBufferView's byte length ({length}) exceeds the number of bytes of entropy available via this API (65536).").into(),
            InvalidKeyFormat(format) => return format!("Invalid keyFormat argument: {format}").into(),
            InvalidKeyUsages => "Invalid keyUsages argument",
            KeyDataNotBufferSource => "Key data must be a BufferSource for non-JWK formats",
            KeyDataNotJwk => "Key data must be an object for JWK import",
            KdfExport(algorithm) => return format!("{}: Unsupported operation: exportKey", algorithm.name()).into(),
            UsagesNotPermitted => "Cannot create a key using the specified key usages.",
            EmptyUsages => "Usages cannot be empty when creating a key.",
            UsageNotPermitted => "key.usages does not permit this operation",
            AlgorithmMismatch => "key.algorithm does not match that of operation",
            NotExtractable => "key is not extractable",
            UnexpectedKeyType => "The key is not of the expected type",
            UnsupportedImportFormat => "Unsupported import key format for algorithm",
            UnsupportedExportFormat => "Unsupported export key format for algorithm",
            PublicKeyOfSymmetricKey => "getPublicKey can only be called with keys from an asymmetric algorithm",
            PublicKeyOfPublicKey => "getPublicKey can only be called with a private key",
            ExtractableKdfKey => "KDF keys must set extractable=false",
            JwkNotDictionary => "JWK input could not be parsed to a JSON dictionary",
            JwkMemberMissing(member) => return format!("The required JWK member \"{member}\" was missing").into(),
            JwkMemberWrongType { member, expected } => return format!("The JWK member \"{member}\" must be a {}", expected.name()).into(),
            JwkKeyOpWrongType { index } => return format!("The JWK member \"key_ops[{index}]\" must be a string").into(),
            JwkBase64(member) => return format!("The JWK member \"{member}\" could not be base64url decoded or contained padding").into(),
            JwkExtInconsistent => "The \"ext\" member of the JWK dictionary is inconsistent what that specified by the Web Crypto call",
            JwkAlgorithmInconsistent => "The JWK \"alg\" member was inconsistent with that specified by the Web Crypto call",
            JwkUnrecognizedUse => "The JWK \"use\" member could not be parsed",
            JwkUseInconsistent => "The JWK \"use\" member was inconsistent with that specified by the Web Crypto call. The JWK usage must be a superset of those requested",
            JwkKeyOpsInconsistent => "The JWK \"key_ops\" member was inconsistent with that specified by the Web Crypto call. The JWK usage must be a superset of those requested",
            JwkUseAndKeyOpsInconsistent => "The JWK \"use\" and \"key_ops\" properties were both found but are inconsistent with each other.",
            JwkUnexpectedKty(expected) => return format!("The JWK \"kty\" member was not \"{}\"", expected.name()).into(),
            JwkIncorrectKeyLength => "The JWK \"k\" member did not include the right length of key data for the given algorithm.",
            JwkEmptyInteger(member) => return format!("The JWK \"{member}\" member was empty.").into(),
            JwkIntegerLeadingZero(member) => return format!("The JWK \"{member}\" member contained a leading zero.").into(),
            JwkDuplicateKeyOps => "The \"key_ops\" member of the JWK dictionary contains duplicate usages.",
            JwkIncorrectCurve => "The JWK's \"crv\" member specifies a different curve than requested",
            JwkOctetStringLength { member, expected, actual } => return format!("The JWK's \"{member}\" member defines an octet string of length {actual} bytes but should be {expected}").into(),
            AesImportKeyLength => "AES key data must be 128 or 256 bits",
            AesKeyLength => "AES key length must be 128 or 256 bits",
            Aes192Unsupported => "192-bit AES keys are not supported",
            AesCbcIvLength => "The \"iv\" has an unexpected length -- must be 16 bytes",
            AesCtrCounterLength => "The \"counter\" has an unexpected length -- must be 16 bytes",
            AesCtrCounterBits => "The \"length\" member must be >= 1 and <= 128",
            AesCtrInputTooLong => "The input is too large for the counter length.",
            AesGcmTagLength => "The tag length is invalid: Must be 32, 64, 96, 104, 112, 120, or 128 bits",
            AesKwDataLength => "The AES-KW input data length is invalid: not a multiple of 8 bytes",
            ChaCha20KeyLength => "ChaCha20-Poly1305 key data must be 256 bits",
            // Chromium checks for 12 bytes and reports 16.
            ChaCha20IvLength => "The \"iv\" has an unexpected length -- must be 16 bytes",
            ChaCha20TagLength => "The tag length is invalid: Must be 128 bits",
            DataTooSmall => "The provided data is too small",
            HmacEmptyKey => "HMAC key data must not be empty",
            HmacImportLength => "The optional HMAC key length must be shorter than the key data, and by no more than 7 bits.",
            HmacGenerateLengthZero | HmacDerivedLengthZero => "HMAC key length must not be zero",
            RsaModulusLength => "The modulus length must be a multiple of 8 bits and >= 256 and <= 8192",
            RsaPublicExponent => "The \"publicExponent\" must be either 3 or 65537",
            EcIncorrectCurve => "The imported EC key specifies a different curve than requested",
            EcKeyInvalid => "The imported EC key is invalid",
            Ed25519KeyLength => "Ed25519 key data must be 256 bits",
            X25519KeyLength => "X25519 key data must be 256 bits",
            X25519PeerNotPublic => "The public parameter for X25519 key derivation is not a public key",
            X25519PeerAlgorithm => "The public parameter for X25519 key derivation must be for X25519",
            X25519LengthTooLong => "The length provided for X25519 is too large.",
            EcdhPeerNotPublic => "The public parameter for ECDH key derivation is not a public EC key",
            EcdhPeerAlgorithm => "The public parameter for ECDH key derivation must be for ECDH",
            EcdhCurveMismatch => "The public parameter for ECDH key derivation is for a different named curve",
            EcdhLengthTooBig { maximum } => return format!("Length specified for ECDH key derivation is too large. Maximum allowed is {maximum} bits").into(),
            HkdfLengthTooLong => "The length provided for HKDF is too large.",
            HkdfLengthNotByte => "The length provided for HKDF is not a multiple of 8 bits.",
            HkdfLengthMissing => "No length was specified for the HKDF Derive Bits operation.",
            Pbkdf2LengthNotByte => "Length for PBKDF2 key derivation must be a multiple of 8 bits.",
            Pbkdf2LengthMissing => "No length was specified for the PBKDF2 Derive Bits operation.",
            Pbkdf2NoIterations => "PBKDF2 requires iterations > 0",
        };
        text.into()
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.name(), self.message())
    }
}

impl std::error::Error for Error {}
