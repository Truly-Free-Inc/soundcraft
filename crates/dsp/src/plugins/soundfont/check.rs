//! A structural check run before `rustysynth` parses a file. The parser trusts the chunk sizes
//! (it allocates what a size claims) and the zone and generator indices (it indexes with them
//! unchecked), so a damaged or hostile file could make it allocate gigabytes or panic, and a
//! panic in the browser ends the app. This walks the same chunks and refuses such a file first.

type Chunks<'a> = Vec<([u8; 4], &'a [u8])>;

/// `Ok` when `rustysynth` can parse `b` without trusting anything that points outside it.
pub(crate) fn check(b: &[u8]) -> Result<(), String> {
    if b.get(0..4) != Some(b"RIFF") || b.get(8..12) != Some(b"sfbk") {
        return Err("not a RIFF sfbk file".into());
    }
    let mut pos = 12;
    let mut pdta = None;
    for want in [b"INFO", b"sdta", b"pdta"] {
        if b.get(pos..pos + 4) != Some(b"LIST") {
            return Err(format!("no {} list", String::from_utf8_lossy(want)));
        }
        let size = u32_at(b, pos + 4).ok_or("cut short")? as usize;
        let body = b.get(pos + 8..).ok_or("cut short")?;
        if size > body.len() || size < 4 {
            return Err(format!("the {} list runs past the end of the file", String::from_utf8_lossy(want)));
        }
        let chunks = sub_chunks(body.get(4..size).ok_or("cut short")?)?;
        if *want == *b"pdta" {
            pdta = Some(chunks);
        }
        pos += 8 + size;
    }
    tables(&pdta.unwrap_or_default())
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn u16_at(b: &[u8], at: usize) -> Option<usize> {
    Some(usize::from(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?)))
}

/// The sub-chunks of a list body, each inside it.
fn sub_chunks(mut b: &[u8]) -> Result<Chunks<'_>, String> {
    let mut out = Vec::new();
    while !b.is_empty() {
        let id: [u8; 4] = b.get(0..4).and_then(|x| x.try_into().ok()).ok_or("a chunk is cut short")?;
        let size = u32_at(b, 4).ok_or("a chunk is cut short")? as usize;
        let data =
            b.get(8..).and_then(|rest| rest.get(..size)).ok_or_else(|| format!("chunk {} runs past its list", String::from_utf8_lossy(&id)))?;
        out.push((id, data));
        b = b.get(8 + size..).unwrap_or_default();
    }
    Ok(out)
}

fn table<'a>(chunks: &Chunks<'a>, id: &[u8; 4], record: usize) -> Option<&'a [u8]> {
    chunks.iter().rev().find(|(i, _)| i == id).map(|(_, d)| *d).filter(|d| !d.is_empty() && d.len() % record == 0)
}

/// Every index a header or bag holds stays inside the table it points into. Tables with a bad
/// size are left to the parser, which refuses them with an error.
fn tables(chunks: &Chunks<'_>) -> Result<(), String> {
    for (hdr, bag, gen_id, record) in [(b"phdr", b"pbag", b"pgen", 38), (b"inst", b"ibag", b"igen", 22)] {
        let (Some(h), Some(bag), Some(g)) = (table(chunks, hdr, record), table(chunks, bag, 4), table(chunks, gen_id, 4)) else { continue };
        let gens = g.len() / 4 - 1;
        let bag_gens: Vec<usize> = (0..bag.len() / 4).filter_map(|i| u16_at(bag, i * 4)).collect();
        for w in bag_gens.windows(2) {
            if let [a, b] = *w
                && b > a
                && b > gens
            {
                return Err(format!("{} points past its generators", String::from_utf8_lossy(gen_id)));
            }
        }
        let zones = bag_gens.len().saturating_sub(1);
        let starts: Vec<usize> = (0..h.len() / record).filter_map(|i| u16_at(h, i * record + 20 + if record == 38 { 4 } else { 0 })).collect();
        for w in starts.windows(2) {
            if let [a, b] = *w
                && b > a
                && b > zones
            {
                return Err(format!("{} points past its zones", String::from_utf8_lossy(hdr)));
            }
        }
    }
    Ok(())
}
