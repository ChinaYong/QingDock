#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct HomeRenderRow {
    pub(crate) label: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct HomeRenderModel {
    pub(crate) query: String,
    pub(crate) rows: Vec<HomeRenderRow>,
    pub(crate) blank: bool,
    pub(crate) filtered_out: bool,
    pub(crate) recent_count: usize,
    pub(crate) has_pins: bool,
}
