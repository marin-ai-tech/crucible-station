//! Identity and entity count of the authored map actually loaded for a case.

pub(crate) struct MapWitness {
    pub(crate) sha256: String,
    pub(crate) version: String,
    pub(crate) entities: usize,
}
