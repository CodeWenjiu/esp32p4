use super::*;

const DST: u32 = 0x4000_0000;
const SRC: u32 = 0x5000_0000;

fn check_links(chain: &Chain, dst: u32, src: u32, len: usize) {
    let [rx_base, tx_base] = chain.addresses();
    for (i, offset) in (0..len).step_by(BLOCK).enumerate() {
        let size = (len - offset).min(BLOCK);
        let last = offset + size == len;
        let next = |base: u32| {
            if last {
                0
            } else {
                base.wrapping_add(((i + 1) * size_of::<Link>()) as u32)
            }
        };

        let rx = chain.rx[i];
        assert_eq!(rx.flags, OWNER | size as u32);
        assert_eq!(rx.data, dst + offset as u32);
        assert_eq!(rx.next, next(rx_base));
        assert_eq!(rx.reserved, 0);

        let mut flags = OWNER | ((size as u32) << 12) | size as u32;
        if last {
            flags |= EOF;
        }
        let tx = chain.tx[i];
        assert_eq!(tx.flags, flags);
        assert_eq!(tx.data, src + offset as u32);
        assert_eq!(tx.next, next(tx_base));
        assert_eq!(tx.reserved, 0);
    }
}

fn write_back(chain: &mut Chain, len: usize) {
    for (i, offset) in (0..len).step_by(BLOCK).enumerate() {
        let size = (len - offset).min(BLOCK);
        let mut flags = (size as u32) << 12;
        if offset + size == len {
            flags |= EOF;
        }
        chain.rx[i].flags = flags;
    }
}

#[test]
fn prepare_accepts_line_aligned_batches() {
    let mut chain = Chain::default();

    assert!(chain.prepare(DST, SRC, LINE));
    check_links(&chain, DST, SRC, LINE);

    assert!(chain.prepare(DST, SRC, BATCH));
    check_links(&chain, DST, SRC, BATCH);

    assert!(!chain.prepare(DST + 1, SRC, LINE));
    assert!(!chain.prepare(DST, SRC + 1, LINE));
    assert!(!chain.prepare(DST, SRC, LINE + 1));
}

#[test]
fn prepare_rejects_zero_oversize_and_overflow() {
    let mut chain = Chain::default();

    assert!(!chain.prepare(DST, SRC, 0));
    assert!(!chain.prepare(DST, SRC, BATCH + LINE));

    let top = !(LINE as u32 - 1);
    assert!(!chain.prepare(top, SRC, LINE * 2));
    assert!(!chain.prepare(DST, top, LINE * 2));
}

#[test]
fn prepare_chains_four_descriptors_with_short_tail() {
    let mut chain = Chain::default();
    let len = 3 * BLOCK + 256;

    assert!(chain.prepare(DST, SRC, len));
    check_links(&chain, DST, SRC, len);

    assert_eq!(chain.rx[3].data, DST + (3 * BLOCK) as u32);
    assert_eq!(chain.tx[3].data, SRC + (3 * BLOCK) as u32);
    assert_eq!(chain.tx[3].flags & 0xfff, 256);
    assert_eq!((chain.tx[3].flags >> 12) & 0xfff, 256);
    assert_eq!(chain.tx[3].flags & EOF, EOF);
    assert_eq!(chain.tx[2].flags & EOF, 0);
    assert_eq!(chain.rx[3].next, 0);
    assert_eq!(chain.tx[3].next, 0);
}

#[test]
fn received_accepts_matching_writeback() {
    let mut chain = Chain::default();
    let len = 3 * BLOCK + 256;

    assert!(chain.prepare(DST, SRC, len));
    assert!(!chain.received(len));

    write_back(&mut chain, len);
    assert!(chain.received(len));
    assert!(!chain.received(0));
    assert!(!chain.received(BATCH + LINE));
}

#[test]
fn received_rejects_bad_writeback() {
    let mut chain = Chain::default();
    let len = 2 * BLOCK;
    assert!(chain.prepare(DST, SRC, len));

    write_back(&mut chain, len);
    chain.rx[1].flags |= OWNER;
    assert!(!chain.received(len));

    write_back(&mut chain, len);
    chain.rx[1].flags = ((BLOCK as u32 + 1) << 12) | EOF;
    assert!(!chain.received(len));

    write_back(&mut chain, len);
    chain.rx[1].flags = (BLOCK as u32) << 12;
    assert!(!chain.received(len));

    write_back(&mut chain, len);
    chain.rx[0].flags |= EOF;
    assert!(!chain.received(len));
}

#[test]
fn prepare_shrinks_and_reuses_chain() {
    let mut chain = Chain::default();
    let [rx_base, tx_base] = chain.addresses();

    assert!(chain.prepare(DST, SRC, BATCH));
    assert_eq!(chain.rx[3].next, 0);

    let short = BLOCK + LINE;
    assert!(chain.prepare(DST, SRC, short));
    check_links(&chain, DST, SRC, short);
    assert_eq!(
        chain.rx[0].next,
        rx_base.wrapping_add(size_of::<Link>() as u32)
    );
    assert_eq!(
        chain.tx[0].next,
        tx_base.wrapping_add(size_of::<Link>() as u32)
    );
    assert_eq!(chain.rx[1].next, 0);
    assert_eq!(chain.tx[1].next, 0);
    assert_eq!(chain.tx[1].flags & EOF, EOF);
    assert_ne!(chain.rx[2].flags & OWNER, 0);

    write_back(&mut chain, short);
    assert!(chain.received(short));
}
