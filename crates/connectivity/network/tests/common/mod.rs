use smoltcp::wire::{
    ArpOperation, ArpPacket, ArpRepr, EthernetAddress, EthernetFrame, EthernetProtocol,
    EthernetRepr, Ipv4Address,
};

pub fn arp_reply(
    sender: (EthernetAddress, Ipv4Address),
    target: (EthernetAddress, Ipv4Address),
) -> Vec<u8> {
    let eth = EthernetRepr {
        src_addr: sender.0,
        dst_addr: target.0,
        ethertype: EthernetProtocol::Arp,
    };
    let arp = ArpRepr::EthernetIpv4 {
        operation: ArpOperation::Reply,
        source_hardware_addr: sender.0,
        source_protocol_addr: sender.1,
        target_hardware_addr: target.0,
        target_protocol_addr: target.1,
    };
    let mut frame = vec![0; eth.buffer_len() + arp.buffer_len()];
    let (header, payload) = frame.split_at_mut(eth.buffer_len());
    eth.emit(&mut EthernetFrame::new_unchecked(header));
    arp.emit(&mut ArpPacket::new_unchecked(payload));
    frame
}
