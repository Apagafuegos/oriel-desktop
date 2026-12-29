//! What Oriel tells the system about itself, as `authenticatorGetInfo` of CTAP in CBOR.

fn text(it: &str) -> Vec<u8> {
    // All of them are shorter than 24 bytes, so the length is in the first byte.
    let mut bytes = vec![0x60 | it.len() as u8];
    bytes.extend_from_slice(it.as_bytes());
    bytes
}

/// No extensions are named, because the system hands over what is named here, such as `prf`.
pub fn authenticator_info(model: &[u8; 16]) -> Vec<u8> {
    const YES: u8 = 0xf5;
    // ES256 (-7) and EdDSA (-8), which are 0x26 and 0x27 in CBOR.
    let algorithm = |number: u8| {
        let key = [text("type"), text("public-key")].concat();
        [vec![0xa2], text("alg"), vec![number], key].concat()
    };
    [
        vec![0xa5],
        // versions
        [vec![0x01, 0x82], text("FIDO_2_0"), text("FIDO_2_1")].concat(),
        // aaguid
        [&[0x03, 0x50], model.as_slice()].concat(),
        // options
        vec![0x04, 0xa3],
        [text("rk"), vec![YES], text("up"), vec![YES]].concat(),
        [text("uv"), vec![YES]].concat(),
        // transports
        [vec![0x09, 0x81], text("internal")].concat(),
        // algorithms
        [vec![0x0a, 0x82], algorithm(0x26), algorithm(0x27)].concat(),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_the_encoding_of_the_standard() {
        let hex: String = authenticator_info(&[0xab; 16])
            .iter()
            .map(|it| format!("{it:02x}"))
            .collect();
        let expected = concat!(
            "a5",
            "0182684649444f5f325f30684649444f5f325f31",
            "0350abababababababababababababababab",
            "04a362726bf5627570f5627576f5",
            "098168696e7465726e616c",
            "0a82a263616c672664747970656a7075626c69632d6b6579",
            "a263616c672764747970656a7075626c69632d6b6579",
        );
        assert_eq!(hex, expected);
    }
}
