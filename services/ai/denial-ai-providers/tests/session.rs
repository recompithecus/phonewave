use denial_ai_providers::session::Session;
#[test]
fn encrypted_writer_and_reader_interoperate() {
    let mut writer = Session::new().unwrap();
    let mut reader = Session::new().unwrap();
    let example = b"test-fixture";
    assert!(writer.seal(example).is_err());
    writer.open(reader.public()).unwrap();
    reader.open(writer.public()).unwrap();
    let mut packet = writer.seal(example).unwrap();
    assert_ne!(packet.value, example);
    assert_eq!(reader.unseal(&packet).unwrap().as_slice(), example);
    packet.iv.clear();
    assert!(reader.unseal(&packet).is_err());
}
