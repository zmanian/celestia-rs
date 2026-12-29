//! ReCheckTx uses the same receipt and sequence decisions as the packet keeper.
#![expect(clippy::unwrap_used, reason = "test code: failures panic")]

use celestia_proto::ibc::core::channel::v1::{Channel, Order, Packet, State};
use sdk::{Context, ExecMode, Header, Kind, MultiStore};
use x_ibc::STORE_KEY;
use x_ibc::channel::{self, Outcome};

const PORT: &str = "transfer";
const ID: &str = "channel-71";

fn packet() -> Packet {
    Packet {
        sequence: 7,
        source_port: PORT.into(),
        source_channel: "channel-3".into(),
        destination_port: PORT.into(),
        destination_channel: ID.into(),
        timeout_timestamp: 1,
        data: vec![1],
        ..Packet::default()
    }
}

fn setup(ctx: &mut Context<'_>, order: Order) {
    let channel = Channel {
        state: State::Open.into(),
        ordering: order.into(),
        connection_hops: vec!["connection-0".into()],
        ..Channel::default()
    };
    channel::set_channel(ctx, PORT, ID, &channel).unwrap();
}

// Duplicate packets still emit the v8 receive event in the keeper's cache.
// The upgrade boundary takes precedence over an existing receipt.
#[test]
fn recheck_receipt_observes_pending_writes_and_channel_upgrade() {
    let mut stores = MultiStore::new();
    stores.mount(STORE_KEY, Kind::Iavl).unwrap();
    let ctx = &mut Context::new(&mut stores, Header::default(), ExecMode::Finalize);
    setup(ctx, Order::Unordered);
    let p = packet();
    for expected in [Outcome::Done, Outcome::NoOp] {
        assert_eq!(channel::recv_packet_recheck(ctx, &p).unwrap(), expected);
        let events = ctx.events.take();
        assert_eq!(events[0].r#type, "recv_packet");
        assert_eq!(events[1].r#type, "message");
    }
    assert!(channel::has_packet_receipt(ctx, PORT, ID, p.sequence).unwrap());
    let start = b"recvStartSequence/ports/transfer/channels/channel-71".to_vec();
    ctx.set(STORE_KEY, start, 8_u64.to_be_bytes().to_vec())
        .unwrap();
    assert_eq!(channel::recv_packet_recheck(ctx, &p).unwrap_err().code, 19);
    assert!(ctx.events.take().is_empty());
}

// A gap must not move the sequence, and a duplicate must not move it twice.
#[test]
fn ordered_recheck_advances_exactly_once() {
    let mut stores = MultiStore::new();
    stores.mount(STORE_KEY, Kind::Iavl).unwrap();
    let ctx = &mut Context::new(&mut stores, Header::default(), ExecMode::Finalize);
    setup(ctx, Order::Ordered);
    let p = packet();
    assert_eq!(channel::recv_packet_recheck(ctx, &p).unwrap_err().code, 11);
    channel::set_next_sequence_recv(ctx, PORT, ID, 6).unwrap();
    assert_eq!(channel::recv_packet_recheck(ctx, &p).unwrap_err().code, 21);
    assert_eq!(
        channel::get_next_sequence_recv(ctx, PORT, ID).unwrap(),
        Some(6)
    );
    channel::set_next_sequence_recv(ctx, PORT, ID, p.sequence).unwrap();
    for expected in [Outcome::Done, Outcome::NoOp] {
        assert_eq!(channel::recv_packet_recheck(ctx, &p).unwrap(), expected);
        assert_eq!(
            channel::get_next_sequence_recv(ctx, PORT, ID).unwrap(),
            Some(8)
        );
    }
    assert!(!channel::has_packet_receipt(ctx, PORT, ID, p.sequence).unwrap());
}

// A partial counter cannot establish the channel's replay boundary.
#[test]
fn incomplete_upgrade_sequence_never_records_a_receipt() {
    let mut stores = MultiStore::new();
    stores.mount(STORE_KEY, Kind::Iavl).unwrap();
    let ctx = &mut Context::new(&mut stores, Header::default(), ExecMode::Finalize);
    setup(ctx, Order::Unordered);
    let start = b"recvStartSequence/ports/transfer/channels/channel-71".to_vec();
    ctx.set(STORE_KEY, start, vec![1]).unwrap();
    let p = packet();
    assert!(channel::recv_packet_recheck(ctx, &p).is_err());
    assert!(!channel::has_packet_receipt(ctx, PORT, ID, p.sequence).unwrap());
}
