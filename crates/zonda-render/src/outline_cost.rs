//! Limits the work a font can cause while its glyph outlines are read.
//!
//! An outline is a small program: `CFF` charstrings call each other, `glyf` composites nest, and
//! variations apply many times over. A few kilobytes can keep the scaler busy for minutes and still
//! draw nothing, so each glyph is charged here before it is scaled. The charges are estimates of the
//! work that is known to get out of hand, not a model of everything the scaler does.

use std::cell::Cell;
use std::collections::HashMap;

use skrifa::outline::{OutlineGlyphCollection, OutlineGlyphFormat};
use skrifa::raw::ps::cff::{blend::BlendState, dict, fd_select::FdSelect, index::Index, v1::Cff};
use skrifa::raw::ps::charstring::{self, CharstringContext, CharstringKind, NullSink};
use skrifa::raw::tables::glyf::{Glyf, Glyph};
use skrifa::raw::tables::gvar::Gvar;
use skrifa::raw::tables::loca::Loca;
use skrifa::raw::tables::variations::{ItemVariationStore, PackedPointNumbers};
use skrifa::raw::types::{F2Dot14, GlyphId};
use skrifa::raw::{FontRead, FontRef, TableProvider, limits, model};

// The charges are in units of about a nanosecond. They come from timing fonts that are full of one
// kind of work, in an optimized build, so that no kind of outline has a much smaller budget than
// another.

/// Charged for every glyph and every component, even an empty one.
const GLYPH_COST: usize = 40;

/// Charged for every point and every contour of a `glyf` outline.
const POINT_COST: usize = 8;
const CONTOUR_COST: usize = 3;

/// Charged for every variation of a glyph, and again for one that applies at the font's weight.
const TUPLE_COST: usize = 8;
const ACTIVE_TUPLE_COST: usize = 20;

/// Charged for every point, contour or component of a glyph when a variation applies to it.
const VARIED_PART_COST: usize = 2;

/// Charged for every axis of a variation or a region.
const AXIS_COST: usize = 6;

/// Charged for every point that a variation lists by number, to read it once for each coordinate.
const LISTED_POINT_COST: usize = 10;

/// Charged for every byte of a charstring or a DICT.
const PROGRAM_BYTE_COST: usize = 10;

/// Charged for a two-byte charstring operator, on top of its bytes. This is what the slowest of
/// them (`roll`) takes with a full stack.
const ESCAPE_COST: usize = 1_000;

/// Charged for every subroutine call, on top of what the subroutine does.
const CALL_COST: usize = 40;

/// Charged for every region that a CFF2 variation or an advance reads, on top of its axes.
const REGION_COST: usize = 8;

/// Region scalars that a CFF2 variation keeps. It computes any others again for each use.
const KEPT_REGIONS: usize = 16;

/// Work units left for the outlines of one text layer. Once a cost does not fit, nothing does.
///
/// A unit is about a nanosecond of an optimized build.
pub(crate) struct OutlineBudget(Cell<Option<u64>>);

impl OutlineBudget {
    pub(crate) fn new(units: u64) -> Self {
        Self(Cell::new(Some(units)))
    }

    /// Takes `units` from the budget, or returns `None` when they are not there.
    fn spend(&self, units: usize) -> Option<()> {
        let left = self
            .0
            .get()
            .and_then(|left| left.checked_sub(u64::try_from(units).ok()?));
        self.0.set(left);
        left.map(drop)
    }
}

/// Charges the glyphs of one font at one variation to an [`OutlineBudget`].
pub(crate) struct OutlineCosts<'a> {
    outlines: Outlines<'a>,
    /// Empty at the font's default variation, where no variation data is read.
    coords: &'a [F2Dot14],
}

enum Outlines<'a> {
    Glyf {
        glyf: Glyf<'a>,
        loca: Loca<'a>,
        gvar: Option<Gvar<'a>>,
    },
    Cff(Box<CffOutlines<'a>>),
    /// The scaler draws nothing for this font.
    None,
}

impl<'a> OutlineCosts<'a> {
    /// Reads the outline tables of `font`, choosing the ones the scaler will choose.
    ///
    /// Returns `None` when the budget runs out or the outlines cannot be charged.
    pub(crate) fn new(
        font: &'a [u8],
        coords: &'a [F2Dot14],
        budget: &OutlineBudget,
    ) -> Option<Self> {
        let coords = if coords.iter().all(|coord| *coord == F2Dot14::ZERO) {
            &[]
        } else {
            coords
        };
        budget.spend(GLYPH_COST)?;
        let font = FontRef::new(font).ok()?;
        for dict in [
            font.cff().ok().and_then(|cff| cff.top_dicts().get(0)),
            font.cff2().ok().map(|cff| cff.top_dict_data()),
        ]
        .into_iter()
        .flatten()
        {
            budget.spend(dict_cost(dict))?;
        }
        let outlines = match OutlineGlyphCollection::new(&font).format() {
            Some(OutlineGlyphFormat::Glyf) => Outlines::Glyf {
                glyf: font.glyf().ok()?,
                loca: font.loca(None).ok()?,
                gvar: font.gvar().ok(),
            },
            Some(OutlineGlyphFormat::Cff) => {
                Outlines::Cff(Box::new(CffOutlines::new(&font, false, budget)?))
            }
            Some(OutlineGlyphFormat::Cff2) => {
                Outlines::Cff(Box::new(CffOutlines::new(&font, true, budget)?))
            }
            Some(_) => return None,
            None => Outlines::None,
        };
        Some(Self { outlines, coords })
    }

    /// Charges `budget` for scaling one glyph. Returns `None` when it cannot be afforded.
    pub(crate) fn charge(&mut self, glyph_id: u16, budget: &OutlineBudget) -> Option<()> {
        let glyph_id = GlyphId::from(glyph_id);
        match &mut self.outlines {
            Outlines::Glyf { glyf, loca, gvar } => {
                let walk = GlyfWalk {
                    glyf,
                    loca,
                    gvar: gvar.as_ref().filter(|_| !self.coords.is_empty()),
                    coords: self.coords,
                    budget,
                };
                walk.charge(glyph_id, 0, &mut 0).map(drop)
            }
            Outlines::Cff(cff) => cff.charge(glyph_id, self.coords, budget),
            Outlines::None => Some(()),
        }
    }
}

struct GlyfWalk<'a, 'b> {
    glyf: &'b Glyf<'a>,
    loca: &'b Loca<'a>,
    gvar: Option<&'b Gvar<'a>>,
    coords: &'b [F2Dot14],
    budget: &'b OutlineBudget,
}

impl GlyfWalk<'_, '_> {
    /// Charges one glyph and its components, and returns the points they add up to.
    ///
    /// `edges` counts components with an outline. The scaler gives up at the same depth and count,
    /// but reads every component without an outline on the way.
    fn charge(&self, glyph_id: GlyphId, depth: usize, edges: &mut usize) -> Option<usize> {
        self.budget.spend(GLYPH_COST)?;
        let Some(glyph) = self.loca.get(glyph_id, self.glyf) else {
            return Some(0);
        };
        match glyph.into_glyph() {
            None => {
                self.charge_variations(glyph_id, 0, false)?;
                Some(0)
            }
            Some(Glyph::Simple(simple)) => {
                let points = simple.num_points();
                self.budget.spend(points * POINT_COST)?;
                let contours = simple.end_pts_of_contours().len();
                self.budget.spend(contours * CONTOUR_COST)?;
                // Each variation visits every contour again.
                self.charge_variations(glyph_id, points + contours, true)?;
                Some(points)
            }
            Some(Glyph::Composite(composite)) => {
                let mut points: usize = 0;
                let mut components: usize = 0;
                for (component, _) in composite.component_glyphs_and_flags() {
                    components += 1;
                    let has_outline = self
                        .loca
                        .get(component, self.glyf)
                        .is_some_and(|glyph| glyph.glyph().is_some());
                    *edges += usize::from(has_outline);
                    let is_too_deep = has_outline && depth >= limits::MAX_RECURSION_DEPTH;
                    if is_too_deep || *edges > limits::MAX_COMPOSITE_EDGES {
                        break;
                    }
                    let added = self.charge(component, depth + 1, edges)?;
                    // Placing a component moves all of its points, at every level.
                    self.budget.spend(added)?;
                    points += added;
                }
                self.charge_variations(glyph_id, components, false)?;
                Some(points)
            }
        }
    }

    /// Charges the variations of a glyph's `parts`: its points and contours, or its components when
    /// it is not simple.
    fn charge_variations(&self, glyph_id: GlyphId, parts: usize, is_simple: bool) -> Option<()> {
        const SHARED_POINTS: u16 = 0x8000;
        const TUPLE_COUNT_MASK: u16 = 0x0fff;
        const PHANTOM_POINTS: usize = 4;

        let Some(gvar) = self.gvar else {
            return Some(());
        };
        let Ok(Some(data)) = gvar.data_for_gid(glyph_id) else {
            return Some(());
        };
        let count = data.read_at::<u16>(0).unwrap_or(0);
        if count & SHARED_POINTS != 0 {
            // The scaler finds the end of this list even when no variation applies.
            let points = data
                .read_at::<u16>(2)
                .ok()
                .and_then(|start| data.split_off(usize::from(start)))
                .map_or(0, |list| {
                    PackedPointNumbers::split_off_front(list).0.count()
                });
            self.budget.spend(usize::from(points) * LISTED_POINT_COST)?;
        }
        let axes = usize::from(gvar.axis_count());
        self.budget
            .spend(usize::from(count & TUPLE_COUNT_MASK) * (TUPLE_COST + axes * AXIS_COST))?;

        let Ok(Some(variations)) = gvar.glyph_variation_data(glyph_id) else {
            return Some(());
        };
        for tuple in variations.tuples() {
            if tuple.compute_scalar(self.coords).is_none() {
                continue;
            }
            self.budget
                .spend(ACTIVE_TUPLE_COST + (parts + PHANTOM_POINTS) * VARIED_PART_COST)?;
            // A tuple that lists no points applies to all of them.
            let points = tuple.point_numbers();
            self.budget.spend(points.len() * LISTED_POINT_COST)?;
            if tuple.has_deltas_for_all_points() {
                // Without parts, the scaler still reads every delta to find the phantom points.
                if parts == 0 {
                    for _ in tuple.deltas() {
                        self.budget.spend(LISTED_POINT_COST)?;
                    }
                }
            } else if !is_simple {
                // Outside simple glyphs, the points in between are stepped over one by one.
                self.budget.spend(points.last().map_or(0, usize::from))?;
            }
        }
        Some(())
    }
}

/// The parts of a `CFF` or `CFF2` table that drawing a glyph reads.
struct CffOutlines<'a> {
    data: &'a [u8],
    is_cff2: bool,
    global_subrs: Index<'a>,
    charstrings: Index<'a>,
    font_dicts: Index<'a>,
    fd_select: Option<FdSelect<'a>>,
    private_dict: std::ops::Range<usize>,
    variations: Option<CffVariations<'a>>,
    /// Work units to look up the two characters that `seac` combines.
    seac_cost: usize,
    subfonts: HashMap<u16, Subfont>,
    font: FontRef<'a>,
}

#[derive(Clone)]
struct CffVariations<'a> {
    store: ItemVariationStore<'a>,
    /// Work units to select variation data, and to apply it once.
    select_cost: usize,
    blend_cost: usize,
}

/// What one Private DICT says about the glyphs that use it.
#[derive(Clone, Copy)]
struct Subfont {
    /// Work units to read it, which the scaler does again for every glyph.
    cost: usize,
    subrs_offset: Option<usize>,
    store_index: u16,
}

impl<'a> CffOutlines<'a> {
    /// Reads the font-wide data exactly as the scaler does, so both follow the same programs.
    fn new(font: &FontRef<'a>, is_cff2: bool, budget: &OutlineBudget) -> Option<Self> {
        let (data, top_dict, global_subrs) = if is_cff2 {
            let cff = font.cff2().ok()?;
            (
                cff.offset_data().as_bytes(),
                cff.top_dict_data(),
                cff.global_subrs().into(),
            )
        } else {
            let cff = font.cff().ok()?;
            (
                cff.offset_data().as_bytes(),
                cff.top_dicts().get(0)?,
                cff.global_subrs().into(),
            )
        };
        let mut cff = Self {
            data,
            is_cff2,
            global_subrs,
            charstrings: Index::Empty,
            font_dicts: Index::Empty,
            fd_select: None,
            private_dict: 0..0,
            variations: None,
            seac_cost: 0,
            subfonts: HashMap::new(),
            font: font.clone(),
        };
        let at = |offset: usize| data.get(offset..).unwrap_or_default();
        for entry in dict::entries(top_dict, None) {
            match entry.ok()? {
                dict::Entry::CharstringsOffset(offset) => {
                    cff.charstrings = Index::new(at(offset), is_cff2).ok()?;
                }
                dict::Entry::FdArrayOffset(offset) => {
                    cff.font_dicts = Index::new(at(offset), is_cff2).ok()?;
                }
                dict::Entry::FdSelectOffset(offset) => {
                    cff.fd_select = Some(FdSelect::read(at(offset).into()).ok()?);
                }
                dict::Entry::PrivateDictRange(range) => cff.private_dict = range,
                dict::Entry::VariationStoreOffset(offset) if is_cff2 => {
                    // The store follows its two-byte length.
                    let store = ItemVariationStore::read(at(offset.checked_add(2)?).into()).ok()?;
                    cff.variations = Some(CffVariations::new(store, budget)?);
                }
                _ => {}
            }
        }
        // Every `seac` reads the first Top DICT again and searches the character set twice. A `CFF2`
        // table gets here too, and is read as if it were `CFF`.
        const PREDEFINED_CHARSET_LEN: usize = 256;
        let dict_cost = Cff::read(data.into())
            .ok()
            .and_then(|table| table.top_dicts().get(0))
            .map_or(0, dict_cost);
        let charset_len = (cff.charstrings.count() as usize).max(PREDEFINED_CHARSET_LEN);
        cff.seac_cost = dict_cost.saturating_add(2 * charset_len);
        Some(cff)
    }

    fn charge(
        &mut self,
        glyph_id: GlyphId,
        coords: &[F2Dot14],
        budget: &OutlineBudget,
    ) -> Option<()> {
        budget.spend(GLYPH_COST)?;
        budget.spend(self.advance_cost(glyph_id, coords))?;
        let subfont_index = self
            .fd_select
            .as_ref()
            .and_then(|select| select.font_index(glyph_id))
            .unwrap_or(0);
        let subfont = match self.subfonts.get(&subfont_index) {
            Some(known) => {
                budget.spend(known.cost)?;
                *known
            }
            None => {
                // The scaler draws nothing when it cannot read a Private DICT.
                let Some(subfont) = self.read_subfont(subfont_index, coords, budget)? else {
                    return Some(());
                };
                self.subfonts.insert(subfont_index, subfont);
                subfont
            }
        };
        let Some(charstring) = self.charstrings.get(glyph_id.to_u32() as usize) else {
            return Some(());
        };
        let subrs = match subfont.subrs_offset {
            Some(offset) => {
                let data = self.data.get(offset..).unwrap_or_default();
                match Index::new(data, self.is_cff2) {
                    Ok(subrs) => subrs,
                    Err(_) => return Some(()),
                }
            }
            None => Index::Empty,
        };
        let blend = match &self.variations {
            Some(variations) => {
                budget.spend(variations.select_cost)?;
                match BlendState::new(variations.store.clone(), coords, subfont.store_index) {
                    Ok(blend) => Some(blend),
                    Err(_) => return Some(()),
                }
            }
            None => None,
        };

        let context = ChargedContext {
            programs: (self.data, &self.charstrings, &self.global_subrs, &subrs),
            variations: self.variations.as_ref(),
            seac_cost: self.seac_cost,
            budget,
        };
        context.charge(charstring).ok()?;
        // Running the program is what follows its calls. Every one is charged before it is made, and
        // any other failure stops the scaler at the same place.
        let _ = charstring::evaluate(&context, blend, charstring, &mut NullSink);
        budget.spend(0)
    }

    /// Reads a Private DICT after charging for it, or returns `Some(None)` when it is malformed.
    fn read_subfont(
        &self,
        index: u16,
        coords: &[F2Dot14],
        budget: &OutlineBudget,
    ) -> Option<Option<Subfont>> {
        let mut cost = 0;
        let mut spend = |units: usize| {
            cost += units;
            budget.spend(units)
        };

        let mut private_dict = self.private_dict.clone();
        if self.font_dicts.count() != 0 {
            let Some(font_dict) = self.font_dicts.get(usize::from(index)) else {
                return Some(None);
            };
            spend(dict_cost(font_dict))?;
            private_dict = 0..0;
            for entry in dict::entries(font_dict, None) {
                match entry {
                    Ok(dict::Entry::PrivateDictRange(range)) => private_dict = range,
                    Ok(_) => {}
                    Err(_) => return Some(None),
                }
            }
        }
        let start = private_dict.start;
        let Some(private_dict) = self.data.get(private_dict) else {
            return Some(None);
        };
        let blend = match &self.variations {
            Some(variations) => {
                spend(variations.select_cost)?;
                spend(count_bytes(private_dict, 22).saturating_mul(variations.select_cost))?;
                spend(count_bytes(private_dict, 23).saturating_mul(variations.blend_cost))?;
                match BlendState::new(variations.store.clone(), coords, 0) {
                    Ok(blend) => Some(blend),
                    Err(_) => return Some(None),
                }
            }
            None => None,
        };
        spend(dict_cost(private_dict))?;
        let mut subrs_offset = None;
        let mut store_index = 0;
        for entry in dict::entries(private_dict, blend) {
            match entry {
                Ok(dict::Entry::SubrsOffset(offset)) => {
                    let Some(offset) = start.checked_add(offset) else {
                        return Some(None);
                    };
                    subrs_offset = Some(offset);
                }
                Ok(dict::Entry::VariationStoreIndex(index)) => store_index = index,
                Ok(_) => {}
                Err(_) => return Some(None),
            }
        }
        Some(Some(Subfont {
            cost,
            subrs_offset,
            store_index,
        }))
    }

    /// Work units to look up a glyph's advance, which the scaler does for some charstrings.
    fn advance_cost(&self, glyph_id: GlyphId, coords: &[F2Dot14]) -> usize {
        if coords.is_empty() {
            return 0;
        }
        let Ok(hvar) = self.font.hvar() else {
            return 0;
        };
        let outer = match hvar.advance_width_mapping() {
            Some(Ok(mapping)) => match mapping.get(glyph_id.to_u32()) {
                Ok(index) => usize::from(index.outer),
                Err(_) => return 0,
            },
            _ => 0,
        };
        let Ok(store) = hvar.item_variation_store() else {
            return 0;
        };
        let axes = store
            .variation_region_list()
            .map_or(0, |regions| usize::from(regions.axis_count()));
        match store.item_variation_data().get(outer) {
            Some(Ok(data)) => {
                usize::from(data.region_index_count()) * (REGION_COST + axes * AXIS_COST)
            }
            _ => 0,
        }
    }
}

impl<'a> CffVariations<'a> {
    fn new(store: ItemVariationStore<'a>, budget: &OutlineBudget) -> Option<Self> {
        let axes = store
            .variation_region_list()
            .map_or(0, |regions| usize::from(regions.axis_count()));
        budget.spend(usize::from(store.item_variation_data_count()) * PROGRAM_BYTE_COST)?;
        let regions = store
            .item_variation_data()
            .iter()
            .flatten()
            .flatten()
            .map(|data| usize::from(data.region_index_count()))
            .max()
            .unwrap_or(0);
        let region_cost = REGION_COST + axes * AXIS_COST;
        Some(Self {
            store,
            select_cost: regions.min(KEPT_REGIONS) * region_cost,
            blend_cost: regions + regions.saturating_sub(KEPT_REGIONS) * region_cost,
        })
    }
}

/// Lets a charstring run, charging each subroutine every time it is called.
struct ChargedContext<'a> {
    /// The CFF table, its charstrings, and the global and local subroutines.
    programs: (&'a [u8], &'a Index<'a>, &'a Index<'a>, &'a Index<'a>),
    variations: Option<&'a CffVariations<'a>>,
    seac_cost: usize,
    budget: &'a OutlineBudget,
}

impl ChargedContext<'_> {
    /// Charges for every byte of `charstring`, and more for those that may be slow operators.
    fn charge(&self, charstring: &[u8]) -> Result<(), model::Error> {
        self.spend(charstring.len().saturating_mul(PROGRAM_BYTE_COST))?;
        self.spend(count_bytes(charstring, 12).saturating_mul(ESCAPE_COST))?;
        if let Some(variations) = self.variations {
            self.spend(count_bytes(charstring, 15).saturating_mul(variations.select_cost))?;
            self.spend(count_bytes(charstring, 16).saturating_mul(variations.blend_cost))?;
        }
        Ok(())
    }

    fn spend(&self, units: usize) -> Result<(), model::Error> {
        self.budget.spend(units).ok_or(model::Error::LimitExceeded)
    }

    fn call<'s>(&self, subroutine: &'s [u8]) -> Result<&'s [u8], model::Error> {
        self.spend(CALL_COST)?;
        self.charge(subroutine)?;
        Ok(subroutine)
    }
}

impl CharstringContext for ChargedContext<'_> {
    fn kind(&self) -> CharstringKind {
        self.programs.kind()
    }

    fn seac_components(&self, base: i32, accent: i32) -> Result<[&[u8]; 2], model::Error> {
        self.spend(self.seac_cost)?;
        let [base, accent] = match self.programs.seac_components(base, accent) {
            Ok(components) => components,
            Err(err) => {
                // Looking for a character that is not there can read on to the end of the table.
                self.spend(self.programs.0.len())?;
                return Err(err);
            }
        };
        Ok([self.call(base)?, self.call(accent)?])
    }

    fn global_subr(&self, index: i32) -> Result<&[u8], model::Error> {
        self.call(self.programs.global_subr(index)?)
    }

    fn subr(&self, index: i32) -> Result<&[u8], model::Error> {
        self.call(self.programs.subr(index)?)
    }
}

fn count_bytes(data: &[u8], wanted: u8) -> usize {
    data.iter().filter(|byte| **byte == wanted).count()
}

/// Work units to read a DICT. Each `FontMatrix` operator in it may read the rest again.
fn dict_cost(dict: &[u8]) -> usize {
    let matrices = dict.windows(2).filter(|pair| *pair == [12, 7]).count();
    dict.len()
        .saturating_mul(PROGRAM_BYTE_COST)
        .saturating_mul(matrices + 1)
}
