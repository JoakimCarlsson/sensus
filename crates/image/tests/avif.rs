//! Reads small AVIF files. The sums are those of pixels that were compared
//! with what Chrome shows.

use image::{Bitmap, Kind, Reel, Space, measure, read, read_deep, read_item};

/// A picture that lets light through, is cut to 40 by 30 pixels, turned and
/// mirrored.
const TURNED: &[u8] = include_bytes!("turned.avif");
/// A picture of 10 bits made of four cells.
const GRID: &[u8] = include_bytes!("grid.avif");
/// Two frames that are shown three times.
const MOVING: &[u8] = include_bytes!("moving.avif");

/// Returns the FNV-1a sum of the pixels of some bitmaps.
fn sum(bitmaps: &[Bitmap]) -> u64 {
    let bytes = bitmaps.iter().flat_map(|own| own.pixels.as_flattened());
    bytes.fold(0xcbf2_9ce4_8422_2325, |sum, byte| {
        (sum ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3)
    })
}

/// Pictures that do not move come out as in Chrome.
#[test]
fn reads_stills() {
    let picture = read(TURNED).unwrap();
    assert_eq!((picture.size(), picture.orientation), ((40, 30), 5));
    assert_eq!(sum(&[picture.bitmap]), 0x5bed_87cd_188a_66ad);
    let picture = read(GRID).unwrap();
    assert_eq!((picture.size(), picture.orientation), ((128, 128), 1));
    assert_eq!(sum(&[picture.bitmap]), 0xa002_3694_f4bb_394a);
}

/// Pictures of 10 bits keep them, with the numbers Chrome gives to textures.
#[test]
fn reads_all_bits() {
    let made = read_deep(GRID, Space::Srgb).unwrap();
    assert_eq!((made.width, made.height), (128, 128));
    let seen = [
        ([22, 14], [0.886_72, 0.505_37, 0.831_54, 1.0]),
        ([82, 42], [0.448, 0.582_03, 0.431_15, 1.0]),
        ([38, 82], [0.093_87, 0.514_65, 0.017_11, 1.0]),
        ([126, 126], [0.953_13, 0.498_78, 0.830_08, 1.0]),
    ];
    for ([x, y], pixel) in seen {
        let own = made.pixels[y * 128 + x];
        let mut parts = own.iter().zip(pixel);
        let is_near = parts.all(|(own, seen)| (own - seen).abs() < 0.002);
        assert!(is_near, "{own:?} instead of {pixel:?}");
    }
    assert_eq!(read_deep(TURNED, Space::Srgb), None);
    assert_eq!(read_deep(MOVING, Space::Srgb), None);
}

/// Frames come with their times, in any order.
#[test]
fn reads_frames() {
    let mut reel = Reel::read(MOVING).unwrap();
    let times: Vec<u32> = reel.durations().collect();
    assert_eq!((reel.loops(), &times[..]), (3, &[80, 300][..]));
    let mut frame = |at| reel.frame(MOVING, at).unwrap().bitmap;
    let both = [frame(0), frame(1)];
    assert_eq!(sum(&both), 0xcd0_74f6_c40f_80a9);
    assert_eq!(frame(1), both[1]);
    assert_eq!(read(MOVING).unwrap().bitmap, both[0]);
    assert!(Reel::read(GRID).is_none() && Reel::read_beside(GRID).is_none());
}

/// The format and the size are known without decoding.
#[test]
fn measures() {
    assert_eq!(Kind::of(TURNED), Some(Kind::Avif));
    assert_eq!(measure(TURNED), Ok(((30, 40), 1)));
    assert_eq!(measure(GRID), Ok(((128, 128), 1)));
    assert_eq!(measure(MOVING), Ok(((48, 32), 1)));
}

/// Damaged files may fail, but nothing else.
#[test]
fn survives_damage() {
    for file in [TURNED, GRID, MOVING] {
        for at in 0..file.len().min(900) {
            let mut own = file.to_vec();
            own[at] ^= 1 << (at % 8);
            let _ = (measure(&own), read(&own), read(&file[..at]));
            let _ = read_deep(&own, Space::DisplayP3);
            let _ = read_deep(&file[..at], Space::Srgb);
            let _ = read_item(&own);
            if let Some(mut reel) = Reel::read_beside(&own) {
                let _ = (reel.frame(&own, 1), reel.frame(&own, 0));
            }
        }
    }
}
