//! The two provisioning modes never share keys or accept each other's records.
use settings::{WifiProfile, mini};
use zeroize::Zeroizing;

const WIFI_RECORD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/wifi.profile"));
pub const COURSE_RECORD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/course.profile"));
const HAS_PROFILES: bool = !WIFI_RECORD.is_empty() || !COURSE_RECORD.is_empty();

// Only the host flasher's private copy of a profile-free ELF can be populated.
#[used]
#[unsafe(link_section = ".mini.setup")]
static SLOT: [u8; mini::LEN] = if HAS_PROFILES {
    [0xff; mini::LEN]
} else {
    mini::EMPTY
};

unsafe extern "C" {
    // Read via the linker symbol so LLVM cannot fold in the build-time fill.
    static __mini_setup: [u8; mini::LEN];
}

pub enum Vault {
    Hardware(p4_v1::Hmac),
    Local(mini::Installation<'static>),
}

impl Vault {
    pub fn new(hardware: Option<p4_v1::Hmac>, local_mac: Option<[u8; 6]>) -> Option<Self> {
        if let Some(hardware) = hardware {
            return Some(Self::Hardware(hardware));
        }
        if HAS_PROFILES {
            return None;
        }
        // SAFETY: mini-ui.x maps the retained SLOT at this symbol in read-only
        // DROM for the life of the application. It is filled only before boot.
        mini::Installation::open(local_mac?, unsafe { &__mini_setup }).map(Self::Local)
    }

    pub fn saved(&self) -> Option<WifiProfile> {
        match self {
            Self::Hardware(_) => WifiProfile::from_record(WIFI_RECORD),
            Self::Local(local) => Some(local.wifi()),
        }
    }

    pub fn wifi_key(&mut self, ssid: &[u8]) -> Option<Zeroizing<[u8; 32]>> {
        match self {
            Self::Hardware(hw) => hw.derive(b"Mini/WPA2/KW/v1/", ssid),
            Self::Local(local) => Some(local.wifi_key(ssid)),
        }
    }

    pub fn tls_seed(&mut self, context: &[u8]) -> Option<Zeroizing<[u8; 32]>> {
        match self {
            Self::Hardware(hw) => hw.derive(b"Mini/TLS/v1/", context),
            Self::Local(local) => Some(local.tls_seed(context)),
        }
    }
}
