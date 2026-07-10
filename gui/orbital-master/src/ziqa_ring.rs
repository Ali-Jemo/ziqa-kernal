//! Stub for SMER compositor event ring.
//! ponytail: always returns None so callers fall back to ziqa_input ABI.
//! Add real ring when kernel SMER lands.

pub struct ZiqaRing;

impl ZiqaRing {
    pub fn open() -> Option<Self> {
        None
    }

    pub fn read_input_events(&mut self, _events: &mut [orbclient::Event]) -> usize {
        0
    }

    pub fn wait_for_events(&mut self) {}
}
