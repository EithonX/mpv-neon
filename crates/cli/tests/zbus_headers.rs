#![cfg(target_os = "linux")]

use zbus::{
    Message,
    message::Flags,
    zvariant::{
        Endian, Value,
        serialized::{Context, Data},
        to_bytes,
    },
};

fn fixture(endian: Endian, extra_code: u8, extra: Value<'_>, flags: u8) -> Vec<u8> {
    let original = Message::method_call("/", "Call")
        .unwrap()
        .destination("org.example.Destination")
        .unwrap()
        .endian(endian)
        .build(&42u32)
        .unwrap();

    let mut bytes = original.data().bytes()[..12].to_vec();
    bytes[2] = flags;
    let field_data = original.data().slice(12..);
    let (mut fields, _): (Vec<(u8, Value<'_>)>, _) = field_data.deserialize().unwrap();
    fields.push((extra_code, extra));

    let serialized_fields = to_bytes(Context::new_dbus(endian, 12), &fields).unwrap();
    bytes.extend_from_slice(serialized_fields.bytes());
    bytes.resize(bytes.len().next_multiple_of(8), 0);
    bytes.extend_from_slice(original.body().data().bytes());
    bytes
}

fn parse(bytes: Vec<u8>, endian: Endian) -> zbus::Result<Message> {
    // SAFETY: these fixtures are complete, well-formed serialized messages.
    unsafe { Message::from_bytes(Data::new(bytes, Context::new_dbus(endian, 0))) }
}

#[test]
fn valid_unknown_header_field() {
    for endian in [Endian::Little, Endian::Big] {
        for code in 10..=255 {
            let msg = parse(
                fixture(endian, code, Value::from(vec![1u32, 2, 3]), 0),
                endian,
            )
            .unwrap();
            assert_eq!(msg.header().member().unwrap().as_str(), "Call");
            assert_eq!(
                msg.header().destination().unwrap().as_str(),
                "org.example.Destination"
            );
            assert_eq!(msg.body().deserialize::<u32>().unwrap(), 42);
        }
    }
}

#[test]
fn valid_unknown_flags() {
    for endian in [Endian::Little, Endian::Big] {
        for bits in 0..=255 {
            // Code 9 is a known field whose value is a u32.
            let msg = parse(fixture(endian, 9, Value::from(0u32), bits), endian).unwrap();
            let flags = msg.primary_header().flags();
            assert_eq!(flags.bits(), bits & 7);
            assert_eq!(flags.contains(Flags::NoReplyExpected), bits & 1 != 0);
            assert_eq!(flags.contains(Flags::NoAutoStart), bits & 2 != 0);
            assert_eq!(flags.contains(Flags::AllowInteractiveAuth), bits & 4 != 0);
            assert_eq!(msg.body().deserialize::<u32>().unwrap(), 42);
            let encoded = to_bytes(Context::new_dbus(endian, 0), msg.primary_header()).unwrap();
            assert_eq!(encoded.bytes()[2], bits & 7);
        }
    }
}

#[test]
fn invalid_zero_and_wrong_known_field_signature() {
    for endian in [Endian::Little, Endian::Big] {
        let zero = fixture(endian, 0, Value::from(0u32), 0);
        assert!(matches!(
            receive(&[zero]).pop().unwrap(),
            Err(zbus::Error::InvalidField)
        ));
        let wrong = fixture(endian, 9, Value::from("not a number"), 0);
        assert!(matches!(
            receive(&[wrong]).pop().unwrap(),
            Err(zbus::Error::Variant(_))
        ));
    }
}

#[test]
fn invalid_unknown_field_signature() {
    for endian in [Endian::Little, Endian::Big] {
        let mut bytes = fixture(endian, 127, Value::from(42u32), 0);
        // The only field with code 127 followed by length=1, signature=u, NUL.
        let pos = bytes
            .windows(4)
            .position(|b| b == [127, 1, b'u', 0])
            .unwrap();
        bytes[pos + 2] = b'!';
        assert!(matches!(
            receive(&[bytes]).pop().unwrap(),
            Err(zbus::Error::InvalidField)
        ));
    }
}
fn receive(fixtures: &[Vec<u8>]) -> Vec<zbus::Result<Message>> {
    use std::{
        io::Write,
        net::{Shutdown, TcpListener, TcpStream},
        sync::mpsc,
        time::Duration,
    };
    use zbus::blocking::connection::Builder;

    // A loopback-only already-authenticated peer exercises the production wire reader.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut sender = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    sender
        .set_write_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let (receiver, _) = listener.accept().unwrap();
    let connection = Builder::authenticated_socket(
        async_io::Async::new(receiver).unwrap(),
        zbus::Guid::generate(),
    )
    .unwrap()
    .p2p()
    .build()
    .unwrap();
    let mut messages = zbus::blocking::MessageIterator::from(&connection);
    for bytes in fixtures {
        sender.write_all(bytes).unwrap();
    }
    sender.shutdown(Shutdown::Write).unwrap();
    let count = fixtures.len();
    let (tx, rx) = mpsc::sync_channel(1);
    let reader = std::thread::spawn(move || {
        let actual = messages.by_ref().take(count).collect::<Vec<_>>();
        let _ = tx.send(actual);
    });
    let actual = rx
        .recv_timeout(Duration::from_secs(3))
        .expect("wire reader stalled");
    reader.join().unwrap();
    assert_eq!(actual.len(), count, "wire reader dropped messages");
    actual
}

#[test]
fn connection_reads_following_messages_after_unknown_metadata() {
    for endian in [Endian::Little, Endian::Big] {
        let results = receive(&[
            fixture(endian, 127, Value::from(123u32), 1),
            fixture(endian, 9, Value::from(0u32), 129),
            fixture(endian, 9, Value::from(0u32), 1),
        ]);
        for result in results {
            let msg = result.unwrap();
            assert_eq!(msg.header().member().unwrap().as_str(), "Call");
            assert_eq!(msg.primary_header().flags().bits(), 1);
            assert_eq!(msg.body().deserialize::<u32>().unwrap(), 42);
        }
    }
}
