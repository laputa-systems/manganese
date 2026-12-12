use mojo::{Error, HandleClaims, HandleKind, Message, Nullability, OutgoingHeader, StructVersion};

fn header() -> OutgoingHeader {
    OutgoingHeader {
        interface_id: 12,
        name: 45,
        flags: 1,
        trace_nonce: 23,
        request_id: 89,
        creation_ticks_us: -7,
    }
}

#[test]
fn unknown_header_extension_keeps_wire_bytes_and_payload() -> Result<(), Error> {
    let mut wire = header().encode(b"payload!", &[9, 0x8000_0023])?;
    wire.splice(56..56, [0xab; 8]);
    wire[..4].copy_from_slice(&64_u32.to_le_bytes());
    wire[4..8].copy_from_slice(&4_u32.to_le_bytes());
    wire[32..40].copy_from_slice(&32_u64.to_le_bytes());
    wire[40..48].copy_from_slice(&32_u64.to_le_bytes());
    let decoded = Message::decode(&wire)?;
    assert_eq!(decoded.header().version, 4);
    assert_eq!(decoded.header().request_id, Some(89));
    assert_eq!(decoded.payload(), b"payload!");
    assert_eq!(decoded.interface_ids().collect::<Vec<_>>(), [9, 0x8000_0023]);
    assert_eq!(decoded.wire_bytes(), wire);
    Ok(())
}

#[test]
fn claims_respect_struct_versions_and_prohibit_overlapping_objects() -> Result<(), Error> {
    let mut payload = Vec::new();
    for word in [16_u32, 0, 8, 0, 11, 3] {
        payload.extend_from_slice(&word.to_le_bytes());
    }
    payload.extend_from_slice(&[10, 20, 30, 0, 0, 0, 0, 0]);
    let wire = header().encode(&payload, &[])?;
    let decoded = Message::decode(&wire)?;
    let versions = [StructVersion { version: 0, size: 16 }, StructVersion { version: 1, size: 24 }];
    let mut validator = decoded.validator(0);
    assert_eq!(validator.claim_struct(0, &versions)?, &payload[..16]);
    assert_eq!(validator.pointer(8, Nullability::Required)?, Some(16));
    assert_eq!(validator.claim_array(16, 1)?, [10, 20, 30]);
    assert_eq!(validator.claim_array(16, 1), Err(Error::Extent));
    assert_eq!(validator.claim_struct(usize::MAX, &versions), Err(Error::Extent));
    Ok(())
}

#[test]
fn attached_and_associated_claims_are_ordered_independently() -> Result<(), Error> {
    use HandleKind::{Associated, Attached};
    use Nullability::{Nullable, Required};

    let mut claims = HandleClaims::new(3, 2);
    assert_eq!(claims.claim(Attached, 1, Required)?, Some(1));
    assert_eq!(claims.claim(Associated, 0, Required)?, Some(0));
    assert_eq!(claims.claim(Attached, 0, Required), Err(Error::HandleIndex));
    assert_eq!(claims.claim(Associated, u32::MAX, Nullable)?, None);
    assert_eq!(claims.claim(Associated, 1, Required)?, Some(1));
    assert_eq!(claims.claim(Attached, 3, Required), Err(Error::HandleIndex));
    assert_eq!(claims.claim(Attached, 2, Required)?, Some(2));
    Ok(())
}
