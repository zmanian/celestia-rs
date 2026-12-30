//! The v8 and v10 hosts expose different application bytes to ABCI.

use celestia_proto::ibc::core::channel::v1::{Channel, Order, Packet};
use cosmos_sdk_ibc::events::Operation;
use x_ibc::{channel::packet_event_for, host::IbcGo};

// v8 emits raw and hex bytes. v10 drops the raw application fields.
// A list of invalid bytes must round trip in Go's string representation.
#[test]
fn write_ack_events_keep_the_selected_raw_and_hex_fields() {
    let packet = Packet {
        sequence: 42,
        data: vec![0xff, 0x00, 0x80],
        ..Packet::default()
    };
    let channel = Channel {
        ordering: Order::Unordered as i32,
        connection_hops: vec!["connection-1".to_owned()],
        ..Channel::default()
    };
    let ack = [0x80, 0xff];
    let kind = Operation::WriteAcknowledgement(&ack);
    for host in [IbcGo::V8, IbcGo::V10] {
        let [emitted, module] = packet_event_for(host, kind, &packet, &channel);
        assert_eq!(emitted.r#type, "write_acknowledgement");
        assert_eq!(module.r#type, "message");
        assert_eq!(module.attributes[0].key, "module");
        assert_eq!(module.attributes[0].value, "ibc_channel");
        let attributes = &emitted.attributes;
        let get = |key| {
            attributes
                .iter()
                .find(|a| a.key == key)
                .map(|a| a.value.as_str())
        };
        assert_eq!(get("packet_data_hex"), Some("ff0080"));
        assert_eq!(get("packet_ack_hex"), Some("80ff"));
        assert_eq!(get("connection_id"), Some("connection-1"));
        if host == IbcGo::V8 {
            assert_eq!(
                gostr::to_go_bytes(get("packet_data").unwrap()).as_ref(),
                packet.data
            );
            assert_eq!(gostr::to_go_bytes(get("packet_ack").unwrap()).as_ref(), ack);
        } else {
            assert!(get("packet_data").is_none());
            assert!(get("packet_ack").is_none());
        }
    }
}
