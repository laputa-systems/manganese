use pkcs8::AlgorithmIdentifierRef;
use pkcs8::der::asn1::{AnyRef, OctetStringRef};
use pkcs8::der::{Decode, SliceReader, Tag, Tagged};

use crate::Error;

/// What Chromium reads of a PKCS#8 `PrivateKeyInfo`.
pub(crate) struct ImportedPrivateKeyInfo<'a> {
    pub(crate) algorithm: AlgorithmIdentifierRef<'a>,
    pub(crate) private_key: &'a [u8],
}

impl<'a> ImportedPrivateKeyInfo<'a> {
    /// Like BoringSSL's `EVP_PKEY_from_private_key_info`, this requires version 0 and
    /// nothing after the structure, but ignores, unparsed, whatever follows the
    /// private key inside it.
    pub(crate) fn from_der(der: &'a [u8]) -> Result<Self, Error> {
        let outer = AnyRef::from_der(der).map_err(|_| Error::Data)?;
        if outer.tag() != Tag::Sequence { return Err(Error::Data); }
        let mut body = SliceReader::new(outer.value()).map_err(|_| Error::Data)?;
        if u8::decode(&mut body).map_err(|_| Error::Data)? != 0 { return Err(Error::Data); }
        let algorithm = AlgorithmIdentifierRef::decode(&mut body).map_err(|_| Error::Data)?;
        let private_key = OctetStringRef::decode(&mut body).map_err(|_| Error::Data)?.as_bytes();
        Ok(Self { algorithm, private_key })
    }
}
