//! AVIF: pictures of AV1 in the boxes of ISO/IEC 23008-12, also with several
//! frames.

use crate::reel::{Cell, Film, Leaves};
use crate::{Bitmap, Broken, Deep, MOST_DEEP_PIXELS, MOST_PIXELS, Picture, Pixel, Reel, Space};
use std::borrow::Cow;
use std::ops::Range;
use std::sync::Arc;
use video::{Colours, Decode, Layout, Meaning, Plane, Samples, Shades, av1};

/// The most cells of a grid that are decoded at once.
const MOST_AT_ONCE: usize = 8;

/// Data that ends where more has to be.
const ENDS: Broken = Broken("a box ends early");

/// The name of a kind of box or item.
type Name = [u8; 4];

/// Reads numbers off the front of data.
struct Reader<'d>(&'d [u8]);

impl<'d> Reader<'d> {
    /// Takes bytes.
    fn take(&mut self, count: usize) -> Result<&'d [u8], Broken> {
        let (own, rest) = self.0.split_at_checked(count).ok_or(ENDS)?;
        self.0 = rest;
        Ok(own)
    }

    /// Takes a number of up to eight bytes.
    fn number(&mut self, bytes: usize) -> Result<u64, Broken> {
        let own = self.take(bytes)?.iter();
        Ok(own.fold(0, |sum, byte| sum << 8 | u64::from(*byte)))
    }

    /// Takes a number of up to four bytes.
    fn small(&mut self, bytes: usize) -> Result<u32, Broken> {
        Ok(self.number(bytes)? as u32)
    }

    /// Takes a name.
    fn name(&mut self) -> Result<Name, Broken> {
        Ok(self.small(4)?.to_be_bytes())
    }

    /// Takes the version and the flags of a box.
    fn version(&mut self) -> Result<(u8, u32), Broken> {
        let own = self.small(4)?;
        Ok(((own >> 24) as u8, own & 0xff_ffff))
    }
}

/// Goes through boxes. Stops at a broken one.
struct Boxes<'d>(&'d [u8]);

impl<'d> Iterator for Boxes<'d> {
    type Item = (Name, &'d [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        let mut reader = Reader(self.0);
        let size = reader.number(4).ok()?;
        let name = reader.name().ok()?;
        let rest = match size {
            0 => reader.0.len(),
            1 => usize::try_from(reader.number(8).ok()?.checked_sub(16)?).ok()?,
            size => (size as usize).checked_sub(8)?,
        };
        let body = reader.take(rest).ok()?;
        self.0 = reader.0;
        Some((name, body))
    }
}

/// Returns the content of the first box with a name.
fn find<'d>(data: &'d [u8], name: &Name) -> Option<&'d [u8]> {
    Boxes(data).find(|own| own.0 == *name).map(|own| own.1)
}

/// Returns the content of a box in boxes.
fn find_deep<'d>(data: &'d [u8], path: &[&Name]) -> Option<&'d [u8]> {
    path.iter().try_fold(data, |data, name| find(data, name))
}

/// Reports whether data starts like an AVIF file.
pub fn is_avif(data: &[u8]) -> bool {
    let Some((size, rest)) = data.split_first_chunk::<4>() else {
        return false;
    };
    let size = (u32::from_be_bytes(*size) as usize).saturating_sub(4);
    let own = &rest[..size.min(rest.len())];
    let Some(brands) = own.strip_prefix(b"ftyp") else {
        return false;
    };
    let mut brands = brands.as_chunks::<4>().0.iter().enumerate();
    brands.any(|(at, brand)| at != 1 && matches!(brand, b"avif" | b"avis"))
}

/// Properties of a picture.
type Properties<'d> = Vec<(Name, &'d [u8])>;

/// What is stored in a file.
struct Item<'d> {
    /// The number.
    id: u32,
    /// The kind.
    kind: Name,
    /// The data.
    data: Cow<'d, [u8]>,
    /// The properties.
    properties: Properties<'d>,
}

/// Returns the content of the first property with a name.
fn property<'d>(properties: &Properties<'d>, name: &Name) -> Option<&'d [u8]> {
    let mut all = properties.iter();
    all.find(|own| own.0 == *name).map(|own| own.1)
}

/// Properties that may be marked as those without which an item cannot be
/// shown.
const KNOWN: [&Name; 15] = [
    b"ispe", b"pixi", b"colr", b"av1C", b"auxC", b"clap", b"irot", b"imir", b"a1op", b"lsel",
    b"a1lx", b"pasp", b"clli", b"mdcv", b"cclv",
];

/// Properties that change a picture so that an item is only shown if they are
/// marked as those without which it cannot be.
const CHANGING: [&Name; 3] = [b"clap", b"irot", b"imir"];

/// A link of an item to others.
struct Link {
    /// The kind.
    kind: Name,
    /// The item it belongs to.
    from: u32,
    /// The others.
    to: Vec<u32>,
}

/// The items of a file.
struct Items<'d> {
    /// The number of the one that is shown.
    primary: u32,
    /// All of them.
    all: Vec<Item<'d>>,
    /// Their links.
    links: Vec<Link>,
}

/// The places of the data of items, by their numbers.
type Places<'d> = Vec<(u32, Cow<'d, [u8]>)>;

/// Reads where the data of items is.
fn read_places<'d>(body: &'d [u8], file: &'d [u8], inner: &'d [u8]) -> Result<Places<'d>, Broken> {
    let mut reader = Reader(body);
    let (version, _) = reader.version()?;
    let sizes = reader.small(2)?;
    let size = |at: u32| (sizes >> at & 15).min(8) as usize;
    let id_size = if version < 2 { 2 } else { 4 };
    let count = reader.small(id_size)?;
    let mut places = Vec::new();
    for _ in 0..count {
        let id = reader.small(id_size)?;
        let method = if version > 0 {
            reader.small(2)? & 15
        } else {
            0
        };
        reader.take(2)?;
        let base = reader.number(size(4))?;
        let from = if method == 1 { inner } else { file };
        let mut data = Cow::Borrowed(&[][..]);
        for at in 0..reader.small(2)? {
            if version > 0 {
                reader.take(size(0))?;
            }
            let start = base.saturating_add(reader.number(size(12))?);
            let length = reader.number(size(8))?;
            let own = usize::try_from(start).ok().and_then(|at| from.get(at..));
            let own = own.unwrap_or_default();
            let own = match length {
                0 => own,
                length => &own[..own.len().min(length as usize)],
            };
            if at == 0 {
                data = Cow::Borrowed(own);
            } else if data.len() + own.len() <= file.len() {
                data.to_mut().extend_from_slice(own);
            }
        }
        if method < 2 {
            places.push((id, data));
        }
    }
    Ok(places)
}

/// Reads the links of items.
fn read_links(body: &[u8]) -> Result<Vec<Link>, Broken> {
    let mut reader = Reader(body);
    let id_size = if reader.version()?.0 == 0 { 2 } else { 4 };
    let mut links = Vec::new();
    for (kind, body) in Boxes(reader.0) {
        let mut reader = Reader(body);
        let from = reader.small(id_size)?;
        let count = reader.small(2)?;
        let to = (0..count).map(|_| reader.small(id_size));
        let to = to.collect::<Result<_, _>>()?;
        links.push(Link { kind, from, to });
    }
    Ok(links)
}

/// Gives items their properties.
fn read_properties<'d>(body: &'d [u8], items: &mut [Item<'d>]) -> Result<(), Broken> {
    let all: Properties = Boxes(find(body, b"ipco").ok_or(ENDS)?).collect();
    for (_, body) in Boxes(body).filter(|own| own.0 == *b"ipma") {
        let mut reader = Reader(body);
        let (version, flags) = reader.version()?;
        for _ in 0..reader.small(4)? {
            let id = reader.small(if version == 0 { 2 } else { 4 })?;
            let mut item = items.iter_mut().find(|item| item.id == id);
            for _ in 0..reader.small(1)? {
                let (own, bits) = match flags & 1 {
                    0 => (reader.small(1)?, 7),
                    _ => (reader.small(2)?, 15),
                };
                let index = (own & ((1 << bits) - 1)) as usize;
                let (Some(item), Some(found)) = (&mut item, all.get(index.wrapping_sub(1))) else {
                    continue;
                };
                let is_right = match own >> bits {
                    0 => !CHANGING.contains(&&found.0),
                    _ => KNOWN.contains(&&found.0),
                };
                if !is_right {
                    item.kind = *b"none";
                }
                item.properties.push(*found);
            }
        }
    }
    Ok(())
}

/// Fails if a group of items has more in it than their numbers.
fn check_groups(body: &[u8]) -> Result<(), Broken> {
    for (_, body) in Boxes(body) {
        let mut reader = Reader(body);
        reader.take(8)?;
        let count = reader.small(4)? as usize;
        if count.checked_mul(4) != Some(reader.0.len()) {
            return Err(Broken("a group is not as long as it says"));
        }
    }
    Ok(())
}

/// Fails if what says how a picture is made brighter for better displays cannot
/// be right. That is not a reason if it is of a newer version.
fn check_gains(data: &[u8]) -> Result<(), Broken> {
    const WRONG: Broken = Broken("how to make a picture brighter is wrong");
    let mut reader = Reader(data);
    if reader.small(1)? != 0 || reader.small(2)? != 0 {
        return Ok(());
    }
    let writer = reader.small(2)?;
    let channels = if reader.small(1)? >> 7 == 1 { 3 } else { 1 };
    let mut part = || Ok::<_, Broken>((reader.small(4)?, reader.small(4)?));
    for _ in 0..2 {
        if part()?.1 == 0 {
            return Err(WRONG);
        }
    }
    for _ in 0..channels {
        for at in 0..5 {
            let (above, below) = part()?;
            if below == 0 || at == 2 && above == 0 {
                return Err(WRONG);
            }
        }
    }
    match writer == 0 && !reader.0.is_empty() {
        true => Err(WRONG),
        false => Ok(()),
    }
}

impl<'d> Items<'d> {
    /// Reads what a file says about its items.
    fn read(file: &'d [u8]) -> Result<Items<'d>, Broken> {
        let meta = find(file, b"meta").ok_or(Broken("there are no items"))?;
        let meta = meta.get(4..).ok_or(ENDS)?;
        let mut reader = Reader(find(meta, b"pitm").ok_or(Broken("no item is shown"))?);
        let id_size = if reader.version()?.0 == 0 { 2 } else { 4 };
        let primary = reader.small(id_size)?;
        let inner = find(meta, b"idat").unwrap_or_default();
        let mut places = read_places(find(meta, b"iloc").ok_or(ENDS)?, file, inner)?;
        let mut reader = Reader(find(meta, b"iinf").ok_or(ENDS)?);
        let count_size = if reader.version()?.0 == 0 { 2 } else { 4 };
        reader.take(count_size)?;
        let mut all = Vec::new();
        for (_, body) in Boxes(reader.0).filter(|own| own.0 == *b"infe") {
            let mut reader = Reader(body);
            let (version, _) = reader.version()?;
            if version < 2 {
                continue;
            }
            let id = reader.small(if version == 2 { 2 } else { 4 })?;
            reader.take(2)?;
            let kind = reader.name()?;
            let Some(place) = places.iter().position(|place| place.0 == id) else {
                continue;
            };
            all.push(Item {
                id,
                kind,
                data: places.swap_remove(place).1,
                properties: Vec::new(),
            });
        }
        read_properties(find(meta, b"iprp").ok_or(ENDS)?, &mut all)?;
        find(meta, b"grpl").map_or(Ok(()), check_groups)?;
        let links = find(meta, b"iref").map_or(Ok(Vec::new()), read_links)?;
        Ok(Items {
            primary,
            all,
            links,
        })
    }

    /// Returns an item.
    fn item(&self, id: u32) -> Result<&Item<'d>, Broken> {
        let mut all = self.all.iter();
        all.find(|item| item.id == id)
            .ok_or(Broken("an item is missing"))
    }

    /// Returns the item that says how opaque another is. It must belong to that
    /// one only.
    fn alpha_of(&self, id: u32) -> Option<&Item<'d>> {
        self.all.iter().find(|item| {
            let mut links = self.links.iter().rev();
            let link = links.find(|link| link.kind == *b"auxl" && link.from == item.id);
            let kind = property(&item.properties, b"auxC").and_then(|own| own.get(4..));
            link.is_some_and(|link| link.to == [id]) && kind.is_some_and(is_alpha)
        })
    }

    /// Returns the cells of a grid. Each must belong to that one only, once.
    fn cells(&self, id: u32) -> Result<Vec<&Item<'d>>, Broken> {
        let links = || self.links.iter().filter(|link| link.kind == *b"dimg");
        let link = links().find(|link| link.from == id);
        let cells = link.ok_or(Broken("a grid has no cells"))?.to.iter();
        let mut all: Vec<u32> = links().flat_map(|link| link.to.iter().copied()).collect();
        all.sort_unstable();
        cells
            .map(|id| {
                let first = all.partition_point(|own| own < id);
                if all.get(first + 1) == Some(id) {
                    return Err(Broken("a cell is used twice"));
                }
                self.item(*id)
            })
            .collect()
    }

    /// Decodes an item, which may be a grid.
    fn decode(&self, item: &Item) -> Result<video::Frame, Broken> {
        match &item.kind {
            b"av01" => decode_item(item),
            b"grid" => decode_grid(&Grid::read(&item.data)?, &self.cells(item.id)?),
            _ => Err(Broken("an item is not known")),
        }
    }

    /// Decodes how opaque an item is, if something says so.
    fn decode_alpha(&self, item: &Item) -> Result<Option<video::Frame>, Broken> {
        if let Some(alpha) = self.alpha_of(item.id) {
            size_of(&alpha.properties).ok_or(Broken("an item has no size"))?;
            return self.decode(alpha).map(Some);
        }
        if item.kind != *b"grid" {
            return Ok(None);
        }
        let cells = self.cells(item.id)?;
        let cells: Option<Vec<&Item>> = cells.iter().map(|own| self.alpha_of(own.id)).collect();
        let Some(cells) = cells else {
            return Ok(None);
        };
        decode_grid(&Grid::read(&item.data)?, &cells).map(Some)
    }

    /// Fails if what a file says about its items cannot be right.
    fn check(&self) -> Result<(), Broken> {
        let check_kind = |item: &Item| match &item.kind {
            b"av01" => Ok(()),
            b"grid" => Grid::read(&item.data)
                .and_then(|_| self.cells(item.id))
                .map(drop),
            _ => Err(Broken("an item is not known")),
        };
        check_kind(self.item(self.primary)?)?;
        if let Some(alpha) = self.alpha_of(self.primary) {
            size_of(&alpha.properties).ok_or(Broken("an item has no size"))?;
            check_kind(alpha)?;
        }
        let mut maps = self.links.iter().filter(|link| {
            let of = self.item(link.from);
            link.kind == *b"dimg"
                && link.to.first() == Some(&self.primary)
                && of.is_ok_and(|item| item.kind == *b"tmap")
        });
        maps.try_for_each(|link| check_gains(&self.item(link.from)?.data))
    }
}

/// Reports whether a kind of additional pictures says how opaque others are.
fn is_alpha(kind: &[u8]) -> bool {
    let end = kind.iter().position(|byte| *byte == 0);
    matches!(
        &kind[..end.unwrap_or(kind.len())],
        b"urn:mpeg:mpegB:cicp:systems:auxiliary:alpha" | b"urn:mpeg:hevc:2015:auxid:1"
    )
}

/// Says what is wrong with AV1.
fn broken(error: video::Broken) -> Broken {
    Broken(error.0)
}

/// Reports whether a frame has the depth and the layout its setup tells.
fn is_as_told(frame: &video::Frame, setup: &[u8]) -> bool {
    let Some(own) = setup.get(2) else {
        return true;
    };
    let depth = match own >> 5 & 3 {
        0 | 1 => 8,
        2 => 10,
        _ => 12,
    };
    let layout = match own >> 2 & 7 {
        0 => Layout::Full,
        2 => Layout::HalfWide,
        3 => Layout::Half,
        _ => Layout::Gray,
    };
    (frame.depth, frame.layout) == (depth, layout)
}

/// Decodes a sample of AV1 and returns the last whole frame it shows. What is
/// wrong behind that does not count; `nothing` says that there is none.
fn decode_last(
    decoder: &mut av1::Decoder,
    data: &[u8],
    nothing: Broken,
) -> Result<video::Frame, Broken> {
    let mut frames = Vec::new();
    let result = decoder.decode(data, 0, &mut frames);
    let frame = frames.pop().and_then(Arc::into_inner);
    frame.ok_or_else(|| result.map_or_else(broken, |()| nothing))
}

/// Decodes an item of AV1.
fn decode_item(item: &Item) -> Result<video::Frame, Broken> {
    let setup = property(&item.properties, b"av1C").unwrap_or_default();
    let point = property(&item.properties, b"a1op").and_then(|own| own.first());
    let layer = property(&item.properties, b"lsel").and_then(|own| own.first_chunk());
    let layer = layer.and_then(|own| u8::try_from(u16::from_be_bytes(*own)).ok());
    let mut decoder = av1::Decoder::with_layer(setup, point.copied().unwrap_or_default(), layer)
        .map_err(broken)?;
    let nothing = Broken("an item shows nothing");
    let frame = decode_last(&mut decoder, &item.data, nothing)?;
    if property(&item.properties, b"auxC").is_none() && !is_as_told(&frame, setup) {
        return Err(Broken("an item is not what its setup tells"));
    }
    Ok(frame)
}

/// How a picture is made of cells.
struct Grid {
    /// The cells in a row and the rows.
    count: [usize; 2],
    /// The width and height of the picture.
    size: [u32; 2],
}

impl Grid {
    /// Reads the data of the item.
    fn read(data: &[u8]) -> Result<Grid, Broken> {
        let mut reader = Reader(data);
        reader.take(1)?;
        let size = if reader.small(1)? & 1 == 0 { 2 } else { 4 };
        let rows = reader.small(1)? as usize + 1;
        let columns = reader.small(1)? as usize + 1;
        let size = [reader.small(size)?, reader.small(size)?];
        let pixels = u64::from(size[0]) * u64::from(size[1]);
        if pixels == 0 || pixels > MOST_PIXELS {
            return Err(Broken("the size of a grid is wrong"));
        }
        Ok(Grid {
            count: [columns, rows],
            size,
        })
    }
}

/// Copies the rows of a cell to their place in a plane.
fn copy<T: Copy>(from: &[T], stride: usize, to: &mut [T], width: usize, [x, y]: [usize; 2]) {
    let rows = to.chunks_exact_mut(width).skip(y);
    for (from, to) in from.chunks(stride).zip(rows) {
        let count = stride.min(width - x).min(from.len());
        to[x..x + count].copy_from_slice(&from[..count]);
    }
}

/// Decodes the cells of a grid and puts them together.
fn decode_grid(grid: &Grid, cells: &[&Item]) -> Result<video::Frame, Broken> {
    let [columns, rows] = grid.count;
    if cells.len() != columns * rows {
        return Err(Broken("a grid has another number of cells"));
    }
    let first = av1::describe(&cells[0].data).ok_or(Broken("a cell says nothing"))?;
    let is_alike = |cell: &&Item| {
        cell.kind == *b"av01"
            && av1::describe(&cell.data).is_some_and(|own| {
                (own.width, own.height, own.depth, own.layout)
                    == (first.width, first.height, first.depth, first.layout)
            })
    };
    let [width, height] = grid.size;
    let (cell_width, cell_height) = (u64::from(first.width), u64::from(first.height));
    let covered = [cell_width * columns as u64, cell_height * rows as u64];
    let fits = covered[0] >= width.into() && covered[1] >= height.into();
    if !cells.iter().all(is_alike) || !fits || covered[0] * covered[1] > 2 * MOST_PIXELS {
        return Err(Broken("the cells of a grid do not fit"));
    }
    let shifts = first.layout.shifts();
    let shifts_of = |plane: usize| if plane == 0 { (0, 0) } else { shifts };
    let mut whole: Option<video::Frame> = None;
    for (group, cells) in cells.chunks(MOST_AT_ONCE).enumerate() {
        let frames: Vec<Result<video::Frame, Broken>> = std::thread::scope(|scope| {
            let threads: Vec<_> = cells
                .iter()
                .map(|cell| scope.spawn(|| decode_item(cell)))
                .collect();
            let frames = threads.into_iter().map(|thread| thread.join());
            frames
                .map(|frame| frame.unwrap_or(Err(Broken("a cell cannot be decoded"))))
                .collect()
        });
        for (at, frame) in frames.into_iter().enumerate() {
            let at = group * MOST_AT_ONCE + at;
            let frame = frame?;
            if (frame.width, frame.height) != (first.width, first.height) {
                return Err(Broken("the cells of a grid do not fit"));
            }
            let whole = whole.get_or_insert_with(|| {
                let planes = frame.planes.iter().enumerate().map(|(index, plane)| {
                    let (across, down) = shifts_of(index);
                    let stride = width.div_ceil(1 << across) as usize;
                    let count = stride * height.div_ceil(1 << down) as usize;
                    let samples = match plane.samples {
                        Samples::Bytes(_) => Samples::Bytes(vec![0; count]),
                        Samples::Words(_) => Samples::Words(vec![0; count]),
                    };
                    Plane { samples, stride }
                });
                video::Frame {
                    width,
                    height,
                    planes: planes.collect(),
                    ..frame
                }
            });
            let place = [
                at % columns * first.width as usize,
                at / columns * first.height as usize,
            ];
            if place[0] >= width as usize || place[1] >= height as usize {
                continue;
            }
            for (index, (from, to)) in frame.planes.iter().zip(&mut whole.planes).enumerate() {
                let (across, down) = shifts_of(index);
                let place = [place[0] >> across, place[1] >> down];
                match (&from.samples, &mut to.samples) {
                    (Samples::Bytes(own), Samples::Bytes(all)) => {
                        copy(own, from.stride, all, to.stride, place);
                    }
                    (Samples::Words(own), Samples::Words(all)) => {
                        copy(own, from.stride, all, to.stride, place);
                    }
                    _ => {}
                }
            }
        }
    }
    whole.ok_or(Broken("a grid has no cells"))
}

/// Turns frames into bitmaps as the properties say.
struct Look<'d> {
    /// What the samples mean, if the file tells.
    meaning: Option<Meaning>,
    /// The profile, even if it cannot be read, which leaves it out.
    profile: Option<Cow<'d, [u8]>>,
    /// The light of the brightest pixel, in candela per square metre.
    brightest: Option<f32>,
    /// The width and height of what is shown.
    crop: Option<[u32; 2]>,
    /// Whether colours are multiplied by how opaque they are.
    is_multiplied: bool,
}

impl<'d> Look<'d> {
    /// Reads the properties of a picture.
    fn read(properties: &Properties<'d>, size: Option<[u32; 2]>, is_multiplied: bool) -> Look<'d> {
        let mut meaning = None;
        let mut profile = None;
        for (_, body) in properties.iter().filter(|own| own.0 == *b"colr") {
            match body.split_first_chunk::<4>() {
                Some((b"nclx", &[_, primaries, _, transfer, _, matrix, range, ..])) => {
                    meaning = meaning.or(Some(Meaning {
                        primaries,
                        transfer,
                        matrix,
                        is_full: range >> 7 == 1,
                    }));
                }
                Some((b"prof" | b"rICC", own)) => profile = profile.or(Some(own)),
                _ => {}
            }
        }
        let light = property(properties, b"clli").and_then(|own| own.first_chunk());
        let light = light.map(|own| f32::from(u16::from_be_bytes(*own)));
        let crop = property(properties, b"clap").zip(size);
        Look {
            meaning,
            profile: profile.map(Cow::Borrowed),
            brightest: light.filter(|own| *own > 0.0),
            crop: crop.and_then(|(clap, size)| read_crop(clap, size)),
            is_multiplied,
        }
    }

    /// Keeps the profile apart from the file.
    fn into_owned(self) -> Look<'static> {
        Look {
            profile: self.profile.map(|own| Cow::Owned(own.into_owned())),
            meaning: self.meaning,
            brightest: self.brightest,
            crop: self.crop,
            is_multiplied: self.is_multiplied,
        }
    }

    /// Returns how the colours of a profile are shown.
    fn shades(&self) -> Option<Shades> {
        self.profile.as_deref().and_then(Shades::of_profile)
    }

    /// Cuts a frame and gives it its meaning. Fails if the colours are not known
    /// or what says how opaque it is does not fit.
    fn fit(&self, frame: &mut video::Frame, alpha: Option<&video::Frame>) -> Result<(), Broken> {
        frame.meaning = self.meaning.unwrap_or(frame.meaning);
        if matches!(frame.meaning.matrix, 3 | 10 | 11 | 13 | 14 | 16..) {
            return Err(Broken("the colours of a picture are not known"));
        }
        let size = (frame.width, frame.height);
        if alpha.is_some_and(|alpha| (alpha.width, alpha.height) != size) {
            return Err(Broken("how opaque a picture is has another size"));
        }
        if let Some([width, height]) = self.crop {
            frame.width = width.min(frame.width);
            frame.height = height.min(frame.height);
        }
        Ok(())
    }

    /// Turns a frame into a bitmap, given the shades of the profile.
    fn show(
        &self,
        mut frame: video::Frame,
        alpha: Option<&video::Frame>,
        shades: Option<&Shades>,
    ) -> Result<Bitmap, Broken> {
        self.fit(&mut frame, alpha)?;
        let known = if self.profile.is_some() {
            None
        } else {
            Shades::of(frame.meaning, self.brightest)
        };
        let mut bitmap = Bitmap {
            width: frame.width,
            height: frame.height,
            pixels: frame.to_rgba_still(shades.or(known.as_ref())),
        };
        if let Some(alpha) = alpha {
            add_alpha(&mut bitmap, alpha, self.is_multiplied);
        }
        Ok(bitmap)
    }

    /// Turns a frame into a picture with all its bits.
    fn show_deep(
        &self,
        mut frame: video::Frame,
        alpha: Option<&video::Frame>,
        space: Space,
    ) -> Result<Deep, Broken> {
        self.fit(&mut frame, alpha)?;
        let mut made = Deep {
            width: frame.width,
            height: frame.height,
            pixels: frame.to_numbers(),
        };
        if let Some(alpha) = alpha {
            add_deep_alpha(&mut made, alpha, self.is_multiplied);
        }
        let colours = match self.profile.as_deref() {
            Some(profile) => Some(Colours::Profile(profile)),
            None => Colours::of(frame.meaning),
        };
        made.finish(colours, space);
        Ok(made)
    }
}

/// Sets how opaque pixels are as a frame says, which may be larger. The samples
/// are looked up in a table that is made of how far they are from none and how
/// far all is.
fn set_alpha<P, T: Copy>(
    (pixels, width): (&mut [P], u32),
    alpha: &video::Frame,
    value: impl Fn(i32, i32) -> T,
    set: impl Fn(&mut P, T),
) {
    let scale = 1 << (alpha.depth - 8);
    let (least, span) = if alpha.meaning.is_full {
        (0, 256 * scale - 1)
    } else {
        (16 * scale, 219 * scale)
    };
    let table: Vec<T> = (0..256 * scale)
        .map(|own| value((own - least).clamp(0, span), span))
        .collect();
    let plane = &alpha.planes[0];
    let last = table.len() - 1;
    for (y, row) in pixels.chunks_exact_mut(width as usize).enumerate() {
        let start = y * plane.stride;
        match &plane.samples {
            Samples::Bytes(all) => {
                for (pixel, own) in row.iter_mut().zip(&all[start..]) {
                    set(pixel, table[usize::from(*own)]);
                }
            }
            Samples::Words(all) => {
                for (pixel, own) in row.iter_mut().zip(&all[start..]) {
                    set(pixel, table[usize::from(*own).min(last)]);
                }
            }
        }
    }
}

/// Makes the pixels of a picture with all bits as opaque as a frame says.
fn add_deep_alpha(picture: &mut Deep, alpha: &video::Frame, is_multiplied: bool) {
    let value = |own: i32, span: i32| own as f32 / span as f32;
    let set = |pixel: &mut [f32; 4], own| pixel[3] = own;
    set_alpha((&mut picture.pixels, picture.width), alpha, value, set);
    if !is_multiplied {
        return;
    }
    for [colors @ .., alpha] in &mut picture.pixels {
        for color in colors {
            *color = if *alpha > 0.0 { *color / *alpha } else { 0.0 };
        }
    }
}

/// Makes pixels as opaque as a frame says.
fn add_alpha(bitmap: &mut Bitmap, alpha: &video::Frame, is_multiplied: bool) {
    let pixels = &mut bitmap.pixels;
    let value = |own: i32, span: i32| ((own * 255 + span / 2) / span) as u8;
    let set = |pixel: &mut Pixel, own| pixel[3] = own;
    set_alpha((pixels, bitmap.width), alpha, value, set);
    if !is_multiplied {
        return;
    }
    for pixel in pixels {
        let [colors @ .., alpha] = pixel;
        let alpha = u32::from(*alpha);
        for color in colors {
            let whole = (u32::from(*color) * 255 + alpha / 2).checked_div(alpha);
            *color = whole.unwrap_or_default().min(255) as u8;
        }
    }
}

/// Reads how much of a picture of some size is shown. Returns nothing if that is
/// not made of whole pixels within the picture. Like Chrome, it leaves out parts
/// that do not start at the first pixel.
fn read_crop(clap: &[u8], size: [u32; 2]) -> Option<[u32; 2]> {
    let mut reader = Reader(clap);
    let mut all = [0i64; 8];
    for own in &mut all {
        *own = i64::from(reader.small(4).ok()? as i32);
    }
    let part = |length: [i64; 2], offset: [i64; 2], whole: u32| {
        let is_whole = length[0] > 0 && length[1] > 0 && length[0] % length[1] == 0;
        let shown = length[0].checked_div(length[1])?;
        let rest = i64::from(whole) - shown;
        let is_first = offset[1] > 0 && rest >= 0 && rest * offset[1] == -2 * offset[0];
        (is_whole && is_first).then_some(shown as u32)
    };
    let width = part([all[0], all[1]], [all[4], all[5]], size[0])?;
    Some([width, part([all[2], all[3]], [all[6], all[7]], size[1])?])
}

/// Returns how a picture is turned and then mirrored, as EXIF numbers it.
fn orientation(properties: &Properties) -> u8 {
    let first = |name: &Name| property(properties, name).and_then(|own| own.first());
    let turns = first(b"irot").map_or(0, |own| usize::from(own & 3));
    match first(b"imir").map(|own| own & 1) {
        None => [1, 8, 3, 6][turns],
        Some(0) => [4, 5, 2, 7][turns],
        Some(_) => [2, 7, 4, 5][turns],
    }
}

/// Returns the size that properties tell.
fn size_of(properties: &Properties) -> Option<[u32; 2]> {
    let mut reader = Reader(property(properties, b"ispe")?.get(4..)?);
    Some([reader.small(4).ok()?, reader.small(4).ok()?])
}

/// The data of a frame of a track.
struct Sample {
    /// Where it is in the file.
    place: Range<usize>,
    /// How many units of time it is shown.
    duration: u32,
    /// Whether it needs none of those before it.
    is_key: bool,
}

/// A track of frames.
struct Track<'d> {
    /// The number.
    id: u32,
    /// The tracks this one belongs to, by the kind of the link.
    links: Vec<(Name, u32)>,
    /// What samples are.
    properties: Properties<'d>,
    /// The width and height.
    size: [u32; 2],
    /// How often it is shown; 0 stands for forever.
    loops: u32,
    /// How many units of time a second has.
    scale: u32,
    /// The frames.
    samples: Vec<Sample>,
}

/// Reads how often a track is shown.
fn read_loops(track: &[u8], duration: u64) -> Option<u32> {
    let mut reader = Reader(find_deep(track, &[b"edts", b"elst"])?);
    let (version, flags) = reader.version().ok()?;
    if flags & 1 == 0 {
        return Some(1);
    }
    let size = if version == 1 { 8 } else { 4 };
    let is_endless = duration == u64::MAX >> (64 - 8 * size);
    reader.take(4).ok()?;
    let part = reader.number(size).ok().filter(|part| *part > 0)?;
    if is_endless {
        return None;
    }
    u32::try_from(duration.div_ceil(part)).ok()
}

/// Finds the samples of a track.
fn read_samples(table: &[u8], file: &[u8]) -> Result<Vec<Sample>, Broken> {
    let part = |name: &Name| find(table, name).and_then(|own| own.get(4..));
    let mut sizes = Reader(part(b"stsz").ok_or(ENDS)?);
    let same = sizes.small(4)?;
    let count = sizes.small(4)?;
    let mut groups = Reader(part(b"stsc").ok_or(ENDS)?);
    let group_count = groups.small(4)?;
    let groups: Vec<[u32; 2]> = (0..group_count)
        .map(|_| {
            let own = [groups.small(4)?, groups.small(4)?];
            groups.take(4)?;
            Ok(own)
        })
        .collect::<Result<_, Broken>>()?;
    let (mut chunks, bytes) = match (part(b"stco"), part(b"co64")) {
        (Some(own), _) => (Reader(own), 4),
        (_, Some(own)) => (Reader(own), 8),
        _ => return Err(ENDS),
    };
    let mut times = Reader(part(b"stts").ok_or(ENDS)?);
    times.take(4)?;
    let keys = part(b"stss").map(|own| own.get(4..).unwrap_or_default().as_chunks::<4>().0);
    let mut keys = keys.map(|own| own.iter().map(|own| u32::from_be_bytes(*own)).peekable());
    let mut same_time = (0, 0);
    let mut samples = Vec::new();
    let mut group = 0;
    for chunk in 1..=chunks.small(4)? {
        let mut at = usize::try_from(chunks.number(bytes)?).unwrap_or(usize::MAX);
        while groups.get(group + 1).is_some_and(|own| own[0] <= chunk) {
            group += 1;
        }
        for _ in 0..groups.get(group).map_or(0, |own| own[1]) {
            if samples.len() == count as usize {
                return Ok(samples);
            }
            let size = if same > 0 { same } else { sizes.small(4)? } as usize;
            file.get(at..).and_then(|own| own.get(..size)).ok_or(ENDS)?;
            let place = at..at + size;
            at += size;
            while same_time.0 == 0 {
                same_time = (times.small(4)?, times.small(4)?);
            }
            same_time.0 -= 1;
            let number = samples.len() as u32 + 1;
            let is_key = keys.as_mut().is_none_or(|keys| {
                while keys.next_if(|own| *own < number).is_some() {}
                keys.peek() == Some(&number)
            });
            samples.push(Sample {
                place,
                duration: same_time.1,
                is_key,
            });
        }
    }
    Ok(samples)
}

impl<'d> Track<'d> {
    /// Reads a track.
    fn read(track: &'d [u8], file: &'d [u8]) -> Result<Track<'d>, Broken> {
        let mut head = Reader(find(track, b"tkhd").ok_or(ENDS)?);
        let bytes = if head.version()?.0 == 1 { 8 } else { 4 };
        head.take(2 * bytes)?;
        let id = head.small(4)?;
        head.take(4)?;
        let duration = head.number(bytes)?;
        let media = find(track, b"mdia").ok_or(ENDS)?;
        let mut head = Reader(find(media, b"mdhd").ok_or(ENDS)?);
        let bytes = if head.version()?.0 == 1 { 8 } else { 4 };
        head.take(2 * bytes)?;
        let scale = head.small(4)?.max(1);
        let table = find_deep(media, &[b"minf", b"stbl"]).ok_or(ENDS)?;
        let kinds = find(table, b"stsd").and_then(|own| own.get(8..));
        let kind = find(kinds.ok_or(ENDS)?, b"av01").ok_or(Broken("a track is not AV1"))?;
        let mut reader = Reader(kind);
        reader.take(24)?;
        let size = [reader.small(2)?, reader.small(2)?];
        reader.take(50)?;
        let links = find(track, b"tref").map_or(Vec::new(), |own| {
            let links =
                Boxes(own).filter_map(|(kind, body)| Some((kind, Reader(body).small(4).ok()?)));
            links.collect()
        });
        Ok(Track {
            id,
            links,
            properties: Boxes(reader.0).collect(),
            size,
            loops: read_loops(track, duration).unwrap_or_default(),
            scale,
            samples: read_samples(table, file)?,
        })
    }

    /// Reports whether the track is linked to another.
    fn is_linked(&self, kind: &Name, other: u32) -> bool {
        self.links.contains(&(*kind, other))
    }

    /// Returns what decodes its frames.
    fn lane(&self) -> Lane {
        let setup = property(&self.properties, b"av1C").unwrap_or_default();
        Lane {
            setup: setup.to_vec(),
            places: self.samples.iter().map(|own| own.place.clone()).collect(),
            decoder: None,
        }
    }
}

/// The tracks that are shown.
struct Tracks<'d> {
    /// The one with colours.
    color: Track<'d>,
    /// The one that says how opaque they are.
    alpha: Option<Track<'d>>,
}

impl<'d> Tracks<'d> {
    /// Reads the tracks of a file, if it has frames.
    fn read(file: &'d [u8]) -> Option<Tracks<'d>> {
        let movie = find(file, b"moov")?;
        let tracks = Boxes(movie).filter(|own| own.0 == *b"trak");
        let mut tracks: Vec<Track> = tracks
            .filter_map(|(_, body)| Track::read(body, file).ok())
            .filter(|track| !track.samples.is_empty())
            .collect();
        let is_color = |track: &Track| !track.links.iter().any(|link| link.0 == *b"auxl");
        let color = tracks.remove(tracks.iter().position(is_color)?);
        let mut tracks = tracks.into_iter();
        let alpha = tracks.find(|track| {
            let kind = property(&track.properties, b"auxi").and_then(|own| own.get(4..));
            track.is_linked(b"auxl", color.id) && kind.is_none_or(is_alpha)
        });
        Some(Tracks { color, alpha })
    }

    /// Returns how the frames are shown.
    fn look(&self) -> Look<'d> {
        let color = &self.color;
        let mut alpha = self.alpha.iter();
        let is_multiplied = alpha.any(|alpha| color.is_linked(b"prem", alpha.id));
        Look::read(&color.properties, Some(color.size), is_multiplied)
    }

    /// Returns what decodes the frames.
    fn frames(&self) -> Frames {
        let look = self.look().into_owned();
        Frames {
            shades: look.shades(),
            look,
            color: self.color.lane(),
            alpha: self.alpha.as_ref().map(Track::lane),
            next: 0,
        }
    }

    /// Decodes the first frame of a file with all its bits.
    fn decode_deep(&self, file: &[u8], space: Space) -> Option<Deep> {
        let data = &file[self.color.samples[0].place.clone()];
        if orientation(&self.color.properties) != 1 || !is_deep(data) {
            return None;
        }
        let (own, alpha) = self.frames().decode(file, 0).ok()?;
        self.look().show_deep(own, alpha.as_ref(), space).ok()
    }

    /// Returns the frames.
    fn reel(&self) -> Reel {
        let color = &self.color;
        let look = self.look();
        let [width, height] = look.crop.unwrap_or(color.size);
        let scale = u64::from(color.scale);
        let cells = color.samples.iter().map(|own| {
            let duration = (u64::from(own.duration) * 1000 + scale / 2) / scale;
            Cell {
                area: [0, 0, width, height],
                duration: u32::try_from(duration).unwrap_or(u32::MAX),
                leaves: Leaves::All,
                blends: false,
                is_solid: own.is_key,
            }
        });
        let how = orientation(&color.properties);
        let film = Box::new(self.frames());
        Reel::new(film, cells.collect(), (width, height), color.loops, how).apart()
    }
}

/// Decodes the frames of a track one after the other.
struct Lane {
    /// What the file says about how it is coded.
    setup: Vec<u8>,
    /// Where the data of the frames is.
    places: Vec<Range<usize>>,
    /// The decoder, once it was started.
    decoder: Option<av1::Decoder>,
}

impl Lane {
    /// Decodes the next frame of a file, given its number.
    fn next(&mut self, file: &[u8], at: usize) -> Result<video::Frame, Broken> {
        const GONE: Broken = Broken("a sample is missing");
        let place = self.places.get(at).ok_or(GONE)?;
        let data = file.get(place.clone()).ok_or(GONE)?;
        let decoder = match &mut self.decoder {
            Some(decoder) => decoder,
            none => none.insert(av1::Decoder::new(&self.setup).map_err(broken)?),
        };
        decode_last(decoder, data, Broken("a sample shows nothing"))
    }
}

/// Decodes the frames of tracks.
struct Frames {
    /// How they are shown.
    look: Look<'static>,
    /// The shades of the profile.
    shades: Option<Shades>,
    /// Decodes the colours.
    color: Lane,
    /// Decodes how opaque they are.
    alpha: Option<Lane>,
    /// The number of the frame the decoders are ready for.
    next: usize,
}

impl Frames {
    /// Decodes the colours of a frame of a file and how opaque they are.
    fn decode(
        &mut self,
        file: &[u8],
        at: usize,
    ) -> Result<(video::Frame, Option<video::Frame>), Broken> {
        if at != self.next {
            self.color.decoder = None;
            self.alpha.iter_mut().for_each(|own| own.decoder = None);
        }
        self.next = at + 1;
        let own = self.color.next(file, at)?;
        let alpha = self.alpha.as_mut().filter(|own| at < own.places.len());
        let alpha = alpha.map(|own| own.next(file, at)).transpose()?;
        Ok((own, alpha))
    }
}

impl Film for Frames {
    fn part(&mut self, data: &[u8], at: usize) -> Result<Bitmap, Broken> {
        let (own, alpha) = self.decode(data, at)?;
        self.look.show(own, alpha.as_ref(), self.shades.as_ref())
    }
}

/// Reports whether AV1 has more than 8 bits and is not too large to be kept with
/// all of them.
fn is_deep(data: &[u8]) -> bool {
    av1::describe(data).is_some_and(|own| {
        own.depth > 8 && u64::from(own.width) * u64::from(own.height) <= MOST_DEEP_PIXELS
    })
}

/// Reports whether a file shows its frames, not a single picture.
pub fn is_sequence(data: &[u8]) -> bool {
    data.get(8..12) == Some(b"avis")
}

/// Finds the frames of a file, if there are any.
pub fn reel(data: &[u8]) -> Option<Reel> {
    Some(Tracks::read(data)?.reel())
}

/// Reads a file, of one that shows its frames the first.
pub fn read(data: &[u8]) -> Result<Picture, Broken> {
    match reel(data).filter(|_| is_sequence(data)) {
        Some(mut reel) => reel.frame(data, 0),
        None => read_item(data),
    }
}

/// Reports whether a file has a single picture.
pub fn has_item(data: &[u8]) -> bool {
    Still::read(data).is_ok()
}

/// Reads the single picture of a file.
pub fn read_item(data: &[u8]) -> Result<Picture, Broken> {
    let still = Still::read(data)?;
    let (frame, alpha) = still.decode()?;
    let look = still.look(&frame);
    let shades = look.shades();
    Ok(Picture {
        bitmap: look.show(frame, alpha.as_ref(), shades.as_ref())?,
        orientation: orientation(&still.item().properties),
    })
}

/// Reads the first picture of a file with more than 8 bits.
pub fn read_deep(data: &[u8], space: Space) -> Option<Deep> {
    if let Some(tracks) = Tracks::read(data).filter(|_| is_sequence(data)) {
        return tracks.decode_deep(data, space);
    }
    let still = Still::read(data).ok()?;
    if orientation(&still.item().properties) != 1 || !still.is_deep() {
        return None;
    }
    let (frame, alpha) = still.decode().ok()?;
    let look = still.look(&frame);
    look.show_deep(frame, alpha.as_ref(), space).ok()
}

/// A file with a single picture.
struct Still<'d> {
    /// What is in the file.
    items: Items<'d>,
    /// The place of the one that is shown.
    shown: usize,
}

impl<'d> Still<'d> {
    /// Reads what a file says.
    fn read(data: &'d [u8]) -> Result<Still<'d>, Broken> {
        let items = Items::read(data)?;
        items.check()?;
        let mut all = items.all.iter();
        let shown = all.position(|item| item.id == items.primary);
        Ok(Still {
            shown: shown.ok_or(Broken("an item is missing"))?,
            items,
        })
    }

    /// Returns the item that is shown.
    fn item(&self) -> &Item<'d> {
        &self.items.all[self.shown]
    }

    /// Reports whether it has more than 8 bits.
    fn is_deep(&self) -> bool {
        let item = self.item();
        if item.kind != *b"grid" {
            return is_deep(&item.data);
        }
        let size = Grid::read(&item.data).map(|grid| grid.size);
        let fits = size
            .is_ok_and(|[width, height]| u64::from(width) * u64::from(height) <= MOST_DEEP_PIXELS);
        let cells = self.items.cells(item.id).unwrap_or_default();
        fits && cells.first().is_some_and(|cell| is_deep(&cell.data))
    }

    /// Decodes its colours and how opaque they are.
    fn decode(&self) -> Result<(video::Frame, Option<video::Frame>), Broken> {
        let item = self.item();
        std::thread::scope(|scope| {
            let alpha = scope.spawn(|| self.items.decode_alpha(item));
            let frame = self.items.decode(item);
            let failed = Err(Broken("how opaque a picture is cannot be decoded"));
            Ok((frame?, alpha.join().unwrap_or(failed)?))
        })
    }

    /// Returns how it is shown once it was decoded.
    fn look(&self, frame: &video::Frame) -> Look<'d> {
        let item = self.item();
        let mut links = self.items.links.iter();
        let is_multiplied = links.any(|link| link.kind == *b"prem" && link.from == item.id);
        let size = Some([frame.width, frame.height]);
        Look::read(&item.properties, size, is_multiplied)
    }
}

/// Returns the samples of the single picture of a file that has colours and
/// through which nothing is seen.
pub fn samples(data: &[u8]) -> Option<video::Frame> {
    let items = Items::read(data).ok()?;
    let item = items.item(items.primary).ok()?;
    if items.decode_alpha(item).ok()?.is_some() {
        return None;
    }
    let mut frame = items.decode(item).ok()?;
    let size = Some([frame.width, frame.height]);
    let look = Look::read(&item.properties, size, false);
    frame.meaning = look.meaning.unwrap_or(frame.meaning);
    if let Some([width, height]) = look.crop {
        frame.width = width.min(frame.width);
        frame.height = height.min(frame.height);
    }
    let is_plain = frame.meaning.matrix == 0 || frame.layout == video::Layout::Gray;
    (!is_plain).then_some(frame)
}

/// Returns the size of the picture after it was turned.
pub fn measure(data: &[u8]) -> Option<(u32, u32)> {
    let (properties, size) = match Tracks::read(data).filter(|_| is_sequence(data)) {
        Some(tracks) => (tracks.color.properties, tracks.color.size),
        None => {
            let mut items = Items::read(data).ok()?;
            items.check().ok()?;
            let primary = items.primary;
            let item = items.all.iter_mut().find(|item| item.id == primary)?;
            let properties = std::mem::take(&mut item.properties);
            let size = size_of(&properties)?;
            (properties, size)
        }
    };
    let crop = property(&properties, b"clap").and_then(|clap| read_crop(clap, size));
    let [width, height] = crop.unwrap_or(size);
    Some(if orientation(&properties) >= 5 {
        (height, width)
    } else {
        (width, height)
    })
}
