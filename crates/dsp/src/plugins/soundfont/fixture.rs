//! Small SoundFonts made in code, for tests here and in other crates. No recorded or third-party
//! audio: the samples are a sine and a square wave written by these functions.

/// The tones in [`tiny`]: each sample is 440 Hz at 44 kHz (100 frames a cycle) with key 69 as
/// its root, so key 69 plays 440 Hz and key 57 220 Hz.
pub const ROOT_HZ: f32 = 440.0;

const RATE: u32 = 44_000;
const CYCLE: usize = 100;

/// A font with three presets: bank 0 program 0 "Test Sine", bank 0 program 1 "Test Square",
/// bank 128 program 0 "Test Kit" (the square again, as a drum bank would be).
pub fn tiny() -> Vec<u8> {
    let sine: Vec<i16> = (0..CYCLE * 100).map(|i| (12_000.0 * (std::f32::consts::TAU * i as f32 / CYCLE as f32).sin()) as i16).collect();
    let square: Vec<i16> = (0..CYCLE * 100).map(|i| if i % CYCLE < CYCLE / 2 { 8_000 } else { -8_000 }).collect();
    build(
        "Tiny Test Font",
        &[("Sine", &sine, CYCLE * 3, 69), ("Square", &square, CYCLE * 3, 69)],
        &[("Test Sine", 0, 0, 0), ("Test Square", 0, 1, 1), ("Test Kit", 128, 0, 1)],
    )
}

/// A font of about `bytes` bytes: one looped sine preset whose sample fills the rest.
pub fn sized(bytes: usize) -> Vec<u8> {
    let frames = (bytes / 2).saturating_sub(1024) / CYCLE * CYCLE;
    let sine: Vec<i16> =
        (0..frames.max(CYCLE * 4)).map(|i| (12_000.0 * (std::f32::consts::TAU * (i % CYCLE) as f32 / CYCLE as f32).sin()) as i16).collect();
    build("Large Test Font", &[("Sine", &sine, CYCLE * 3, 69)], &[("Large Sine", 0, 0, 0)])
}

/// A font whose one sample loops over its last eight frames (one sine cycle) with key 0 as its
/// root: low keys play, but a high key would step past the loop in one output sample.
pub fn short_loop() -> Vec<u8> {
    let data: Vec<i16> = (0..400).map(|i| (12_000.0 * (std::f32::consts::TAU * (i % 8) as f32 / 8.0).sin()) as i16).collect();
    build("Short Loop Font", &[("Tone", &data, 392, 0)], &[("Short Loop", 0, 0, 0)])
}

fn name20(out: &mut Vec<u8>, name: &str) {
    let mut n = [0u8; 20];
    for (d, s) in n.iter_mut().zip(name.bytes().take(19)) {
        *d = s;
    }
    out.extend_from_slice(&n);
}

fn chunk(out: &mut Vec<u8>, id: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(id);
    out.extend_from_slice(&u32::try_from(data.len()).unwrap_or(u32::MAX).to_le_bytes());
    out.extend_from_slice(data);
}

fn list(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut data = kind.to_vec();
    data.extend_from_slice(body);
    let mut out = Vec::new();
    chunk(&mut out, b"LIST", &data);
    out
}

fn u16le(v: usize) -> [u8; 2] {
    u16::try_from(v).unwrap_or(u16::MAX).to_le_bytes()
}

fn u32le(v: usize) -> [u8; 4] {
    u32::try_from(v).unwrap_or(u32::MAX).to_le_bytes()
}

/// A SoundFont 2 file: `samples` (name, mono 16-bit data, the frame its loop starts at (it ends at
/// the end), root key), one instrument per sample, and `presets` (name, bank, program, instrument index).
fn build(title: &str, samples: &[(&str, &[i16], usize, u8)], presets: &[(&str, usize, usize, usize)]) -> Vec<u8> {
    let mut info = Vec::new();
    chunk(&mut info, b"ifil", &[2, 0, 1, 0]);
    chunk(&mut info, b"isng", b"EMU8000\0");
    let mut inam = title.as_bytes().to_vec();
    inam.push(0);
    if inam.len() % 2 == 1 {
        inam.push(0);
    }
    chunk(&mut info, b"INAM", &inam);

    // Sample data, each sample followed by the 46 zero frames the format asks for.
    let mut smpl = Vec::new();
    let mut shdr = Vec::new();
    for (name, data, loop_start, root) in samples {
        let start = smpl.len() / 2;
        smpl.extend(data.iter().flat_map(|s| s.to_le_bytes()));
        smpl.extend(std::iter::repeat_n(0u8, 46 * 2));
        let end = start + data.len();
        name20(&mut shdr, name);
        for v in [start, end, start + loop_start, end, RATE as usize] {
            shdr.extend_from_slice(&u32le(v));
        }
        shdr.extend_from_slice(&[*root, 0, 0, 0, 1, 0]);
    }
    name20(&mut shdr, "EOS");
    shdr.extend_from_slice(&[0; 26]);
    let mut sdta = Vec::new();
    chunk(&mut sdta, b"smpl", &smpl);

    // One zone per instrument: loop continuously (generator 54), then its sample (53).
    let (mut inst, mut ibag, mut igen) = (Vec::new(), Vec::new(), Vec::new());
    for (i, (name, ..)) in samples.iter().enumerate() {
        name20(&mut inst, name);
        inst.extend_from_slice(&u16le(i));
        ibag.extend(u16le(i * 2).into_iter().chain([0, 0]));
        igen.extend([54u8, 0, 1, 0]);
        igen.extend([53u8, 0].into_iter().chain(u16le(i)));
    }
    name20(&mut inst, "EOI");
    inst.extend_from_slice(&u16le(samples.len()));
    ibag.extend(u16le(samples.len() * 2).into_iter().chain([0, 0]));
    igen.extend([0u8; 4]);

    // One zone per preset: its instrument (generator 41).
    let (mut phdr, mut pbag, mut pgen) = (Vec::new(), Vec::new(), Vec::new());
    for (i, (name, bank, program, instrument)) in presets.iter().enumerate() {
        name20(&mut phdr, name);
        phdr.extend(u16le(*program).into_iter().chain(u16le(*bank)).chain(u16le(i)).chain([0; 12]));
        pbag.extend(u16le(i).into_iter().chain([0, 0]));
        pgen.extend([41u8, 0].into_iter().chain(u16le(*instrument)));
    }
    name20(&mut phdr, "EOP");
    phdr.extend([0, 0, 0, 0].into_iter().chain(u16le(presets.len())).chain([0; 12]));
    pbag.extend(u16le(presets.len()).into_iter().chain([0, 0]));
    pgen.extend([0u8; 4]);

    let mut pdta = Vec::new();
    for (id, data) in [
        (b"phdr", phdr),
        (b"pbag", pbag),
        (b"pmod", vec![0; 10]),
        (b"pgen", pgen),
        (b"inst", inst),
        (b"ibag", ibag),
        (b"imod", vec![0; 10]),
        (b"igen", igen),
        (b"shdr", shdr),
    ] {
        chunk(&mut pdta, id, &data);
    }

    let mut body = b"sfbk".to_vec();
    body.extend(list(b"INFO", &info));
    body.extend(list(b"sdta", &sdta));
    body.extend(list(b"pdta", &pdta));
    let mut out = Vec::new();
    chunk(&mut out, b"RIFF", &body);
    out
}
