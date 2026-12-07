//! Standalone emulated CANopen node, e.g. on udp_multicast next to the app in another process:
//!   canopen-emulator --interface udp_multicast --channel 239.74.163.2 --node 5

use canopen_transceiver::{bus::CanBus, emulator::EmulatedNode};

fn main() {
    let (mut iface, mut channel, mut bitrate, mut node) = ("udp_multicast".to_string(), None, 500_000u32, 1u8);
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        let value = args.next().unwrap_or_default();
        match flag.as_str() {
            "--interface" => iface = value,
            "--channel" => channel = Some(value),
            "--bitrate" => bitrate = value.parse().unwrap_or_else(|_| exit("--bitrate needs a number")),
            "--node" => node = value.parse().unwrap_or_else(|_| exit("--node needs 1..127")),
            _ => exit("usage: canopen-emulator [--interface NAME] [--channel CH] [--bitrate BPS] [--node ID]"),
        }
    }
    let channel = channel.unwrap_or_else(|| canopen_transceiver::bus::default_channel(&iface).to_string());
    let bus = CanBus::open(&iface, &channel, bitrate).unwrap_or_else(|e| exit(&e));
    let _node = EmulatedNode::start(bus, node).unwrap_or_else(|e| exit(&e));
    println!("Emulated node {node} on {iface}:{channel}. Ctrl+C to quit.");
    loop {
        std::thread::park();
    }
}

fn exit(msg: &str) -> ! {
    eprintln!("{msg}");
    std::process::exit(2);
}
