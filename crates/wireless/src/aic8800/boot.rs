//! D40LN Wi-Fi only, D80N U02C ROM loader. See [`crate::include_u02c!`].
//! Keep raw memory operations private and never retry an unconfirmed command.
use super::{
    control::Identity,
    fullmac::{Error, Poll, Radio, Transport},
};
use sha2::{Digest, Sha256};

const CINIT: u32 = 0x0013_3000;
const PATCH: u32 = 0x0018_8000;
const CALIB: u32 = 0x0013_8000;
const FMAC: u32 = 0x0012_0000;
const CHIP_FLAGS: u32 = 0x4050_0184;
const CALIB_FLAGS: u32 = PATCH + 8;
const FNCALL: u32 = 4;
const DUMMY: u32 = 5;

#[derive(Debug, PartialEq, Eq)]
pub enum ImageError {
    Size,
    Digest,
    Table,
}

/// Embed and verify the pinned U02C release. Expansion at the call site keeps
/// the firmware directory optional for other users of `wireless` (e.g. p4flash).
/// The single-component form returns unverified bytes for transport tests.
#[macro_export]
macro_rules! include_u02c {
    () => {
        $crate::aic8800::boot::U02c::new(
            $crate::include_u02c!("cinit"),
            $crate::include_u02c!("patch"),
            $crate::include_u02c!("patch_tbl"),
            $crate::include_u02c!("calib"),
        )
    };
    ($part:literal) => {
        include_bytes!(concat!(
            env!(
                "AIC8800_FIRMWARE_DIR",
                "enter nix develop or set AIC8800_FIRMWARE_DIR to the absolute U02C directory"
            ),
            "/fmacfw_",
            $part,
            "_8800d80n_u02c.bin"
        ))
    };
}

/// Only this exact release is supported. Verify outside the executor before
/// entering a time-sensitive task. The borrowed bytes cannot change afterwards.
pub struct U02c<'a> {
    cinit: &'a [u8],
    patch: &'a [u8],
    table: &'a [u8],
    calib: &'a [u8],
}

fn pairs(table: &[u8]) -> impl Iterator<Item = (u32, u32)> + '_ {
    table
        .as_chunks::<8>()
        .0
        .iter()
        .map(|&[a, b, c, d, e, f, g, h]| {
            (
                u32::from_le_bytes([a, b, c, d]),
                u32::from_le_bytes([e, f, g, h]),
            )
        })
}

impl<'a> U02c<'a> {
    pub fn new(
        cinit: &'a [u8],
        patch: &'a [u8],
        table: &'a [u8],
        calib: &'a [u8],
    ) -> Result<Self, ImageError> {
        if [cinit.len(), patch.len(), table.len(), calib.len()] != [18536, 23424, 640, 44404] {
            return Err(ImageError::Size);
        }
        let mut hash = Sha256::new();
        for data in [cinit, patch, table, calib] {
            hash.update(data);
        }
        let digest: [u8; 32] = hash.finalize().into();
        if digest
            != [
                0x7c, 0x54, 0xf7, 0xf1, 0x49, 0xea, 0xf6, 0xe6, 0x35, 0x8d, 0x3e, 0x0a, 0xe7, 0x5e,
                0xf3, 0xf0, 0x0e, 0x66, 0xa8, 0x3c, 0xd0, 0x8f, 0xe5, 0x52, 0x71, 0x51, 0x55, 0x48,
                0x25, 0xaa, 0x3b, 0xfa,
            ]
        {
            return Err(ImageError::Digest);
        }
        // Jump slots point at Thumb functions in this patch. The final five
        // vendor entries enable the ROM patch; never accept other MMIO pairs.
        let mut entries = pairs(table);
        for (addr, value) in entries.by_ref().take(49) {
            if !(0x0011_0500..0x0011_1000).contains(&addr)
                || addr & 3 != 0
                || value & 1 == 0
                || !(PATCH..PATCH + patch.len() as u32).contains(&value)
            {
                return Err(ImageError::Table);
            }
        }
        for expected in [
            (0x4003_0084, 0x0018_ff80),
            (0x4003_0000, 0x0004_90e8),
            (0x0018_ff80, 0xbf00_bf00),
            (0x4003_0080, 1),
            (0x4010_001c, 0),
            (0, 0),
        ] {
            if entries.next() != Some(expected) {
                return Err(ImageError::Table);
            }
        }
        Ok(Self {
            cinit,
            patch,
            table,
            calib,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Cinit,
    Patch,
    Table,
    Calib,
    Start,
    Management,
}

impl<T: Transport> Radio<T> {
    async fn read_word(&mut self, addr: u32) -> Result<u32, Error<T::Error>> {
        let reply = self.request::<8>(0x400, &addr.to_le_bytes()).await?;
        let [a, b, c, d, e, f, g, h] = reply;
        if u32::from_le_bytes([a, b, c, d]) != addr {
            return Err(Error::Readback(addr));
        }
        Ok(u32::from_le_bytes([e, f, g, h]))
    }

    async fn upload(
        &mut self,
        base: u32,
        bytes: &[u8],
        chunk: usize,
    ) -> Result<(), Error<T::Error>> {
        for (i, data) in bytes.chunks(chunk).enumerate() {
            let addr = base + (i * chunk) as u32;
            // The ROM expects the entire C struct even for a short last block.
            let mut params = [0; 1032];
            params[..4].copy_from_slice(&addr.to_le_bytes());
            params[4..8].copy_from_slice(&(data.len() as u32).to_le_bytes());
            params[8..8 + data.len()].copy_from_slice(data);
            let status = u32::from_le_bytes(self.request(0x40b, &params).await?);
            if status != 0 {
                return Err(Error::Write(addr, status));
            }
        }
        Ok(())
    }

    async fn start_app(&mut self, addr: u32, mode: u32) -> Result<u32, Error<T::Error>> {
        let mut args = [0; 8];
        args[..4].copy_from_slice(&addr.to_le_bytes());
        args[4..].copy_from_slice(&mode.to_le_bytes());
        // START_APP may run calibration synchronously. Its status is opaque.
        let mut status = [0; 4];
        self.request_into(0x40d, &args, &mut status, 6000, Poll::Active)
            .await?;
        Ok(u32::from_le_bytes(status))
    }

    async fn run_once(
        &mut self,
        flags: u32,
        begin: u32,
        base: u32,
        bytes: &[u8],
    ) -> Result<(), Error<T::Error>> {
        let done = begin << 1;
        let value = self.read_word(flags).await?;
        if value & done != 0 {
            return Ok(());
        }
        if value & begin == 0 {
            self.upload(base, bytes, 1024).await?;
            self.start_app(base + 9, FNCALL).await?;
        }
        for _ in 0..100 {
            self.io.wait_ms(5).await;
            if self.read_word(flags).await? & done != 0 {
                return Ok(());
            }
        }
        Err(Error::NotReady(flags))
    }

    fn check_identity(identity: Identity) -> Result<(), Error<T::Error>> {
        if identity.chip_word != 0x6703_8819 || identity.sub_word != 0x8819_0002 {
            return Err(Error::Unsupported(identity));
        }
        Ok(())
    }

    pub(super) async fn load(
        &mut self,
        identity: Identity,
        images: U02c<'_>,
        mut report: impl FnMut(Stage),
    ) -> Result<u32, Error<T::Error>> {
        Self::check_identity(identity)?;
        // A P4 reset is not a module reset. Never replace a live or partial patch.
        if self.read_word(PATCH).await? == 0x5244_4850 {
            return Err(Error::PatchPresent);
        }
        report(Stage::Cinit);
        self.run_once(CHIP_FLAGS, 1 << 12, CINIT, images.cinit)
            .await?;
        report(Stage::Patch);
        self.upload(PATCH, images.patch, 512).await?;
        report(Stage::Table);
        for (addr, value) in pairs(images.table).take(54) {
            let mut args = [0; 8];
            args[..4].copy_from_slice(&addr.to_le_bytes());
            args[4..].copy_from_slice(&value.to_le_bytes());
            if self.request::<8>(0x402, &args).await? != args {
                return Err(Error::Readback(addr));
            }
        }
        // Leave the Linux-specific GPIO wake and BT configuration untouched.
        report(Stage::Calib);
        self.run_once(CALIB_FLAGS, 1, CALIB, images.calib).await?;
        report(Stage::Start);
        self.read_word(FMAC).await?;
        let status = self.start_app(FMAC, DUMMY).await?;
        self.io.wait_ms(50).await;
        report(Stage::Management);
        Ok(status)
    }
}
