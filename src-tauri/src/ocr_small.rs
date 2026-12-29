// Reads text in a picture with PP-OCRv6 small: one network finds the lines, another reads each of them.
use rten::{Model, NodeId};
use rten_tensor::prelude::*;
use rten_tensor::NdTensor;
use std::path::Path;

/// 8-bit RGB, row by row.
#[derive(Debug, Clone)]
pub struct Picture {
    pub w: usize,
    pub h: usize,
    pub rgb: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

const CHARS: &str = include_str!("../assets/ocr-chars.txt");
/// Longest side given to the line finder. Lines are always read at the full resolution.
const FIND_MAX: usize = 1600;
const PIXEL_MIN: f32 = 0.2;
const LINE_MIN: f32 = 0.45;
/// The finder marks only the core of a line.
const GROW: f32 = 1.4;
const READ_H: usize = 48;
const SURE_MIN: f32 = 0.5;

pub struct Reader {
    find: Model,
    read: Model,
    chars: Vec<&'static str>,
}

impl Reader {
    pub fn load(find: &Path, read: &Path) -> Result<Self, String> {
        let mut chars = vec![""]; // "no character"
        chars.extend(CHARS.lines());
        chars.push(" ");
        Ok(Self {
            find: Model::load_file(find).map_err(|e| e.to_string())?,
            read: Model::load_file(read).map_err(|e| e.to_string())?,
            chars,
        })
    }

    pub fn lines(&self, pic: &Picture) -> Result<Vec<Line>, String> {
        let mut out = Vec::new();
        for (x0, y0, x1, y1) in self.find(pic)? {
            let crop = Crop {
                x: x0,
                y: y0,
                w: x1 - x0,
                h: y1 - y0,
            };
            let (text, sure) = self.read(pic, crop)?;
            if sure >= SURE_MIN && !text.trim().is_empty() {
                // Back to about the height of the letters, which tells paragraphs apart.
                let h = crop.h as f32;
                out.push(Line {
                    text: text.trim().to_string(),
                    x: x0 as f32,
                    y: y0 as f32 + h * 0.12,
                    w: crop.w as f32,
                    h: h * 0.76,
                });
            }
        }
        Ok(out)
    }

    fn find(&self, pic: &Picture) -> Result<Vec<(usize, usize, usize, usize)>, String> {
        let scale = (FIND_MAX as f32 / pic.w.max(pic.h) as f32).min(1.0);
        let fit = |n: usize| (((n as f32 * scale) / 32.0).round() as usize).max(1) * 32;
        let (w, h) = (fit(pic.w), fit(pic.h));
        let all = Crop {
            x: 0,
            y: 0,
            w: pic.w,
            h: pic.h,
        };
        const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
        const STD: [f32; 3] = [0.229, 0.224, 0.225];
        let input = resized(pic, all, w, h, w, |v, c| (v / 255.0 - MEAN[c]) / STD[c]);
        let map = run(&self.find, NdTensor::from_data([1, 3, h, w], input))?;
        let map = map.1;
        let (sx, sy) = (pic.w as f32 / w as f32, pic.h as f32 / h as f32);
        Ok(blobs(&map, w, h)
            .into_iter()
            .map(|b| {
                let (bw, bh) = ((b.x1 - b.x0) as f32, (b.y1 - b.y0) as f32);
                let d = bw * bh * GROW / (2.0 * (bw + bh));
                (
                    ((b.x0 as f32 - d).max(0.0) * sx) as usize,
                    ((b.y0 as f32 - d).max(0.0) * sy) as usize,
                    (((b.x1 as f32 + d) * sx).ceil() as usize).min(pic.w),
                    (((b.y1 as f32 + d) * sy).ceil() as usize).min(pic.h),
                )
            })
            .filter(|b| b.2 > b.0 && b.3 > b.1)
            .collect())
    }

    fn read(&self, pic: &Picture, crop: Crop) -> Result<(String, f32), String> {
        let w = (READ_H * crop.w).div_ceil(crop.h).max(16);
        let full = w.max(320);
        let input = resized(pic, crop, w, READ_H, full, |v, _| v / 127.5 - 1.0);
        let (n, out) = run(&self.read, NdTensor::from_data([1, 3, READ_H, full], input))?;
        if n != self.chars.len() {
            return Err(format!("unexpected model: {} characters", n));
        }
        let (mut text, mut sum, mut count, mut last) = (String::new(), 0.0, 0, 0);
        for step in out.chunks_exact(n) {
            let (best, p) =
                step.iter()
                    .enumerate()
                    .fold((0, f32::MIN), |a, (i, &p)| if p > a.1 { (i, p) } else { a });
            if best != 0 && best != last {
                text.push_str(self.chars[best]);
                sum += p;
                count += 1;
            }
            last = best;
        }
        Ok((text, if count > 0 { sum / count as f32 } else { 0.0 }))
    }
}

/// Size of the last dimension, and all values.
fn run(model: &Model, input: NdTensor<f32, 4>) -> Result<(usize, Vec<f32>), String> {
    let id: NodeId = *model.input_ids().first().ok_or("model without input")?;
    let out = *model.output_ids().first().ok_or("model without output")?;
    let res = model
        .run(vec![(id, input.view().into())], &[out], None)
        .map_err(|e| e.to_string())?;
    let t: rten_tensor::Tensor<f32> = res
        .into_iter()
        .next()
        .ok_or("no output")?
        .try_into()
        .map_err(|_| "unexpected output")?;
    let n = t.shape().last().copied().unwrap_or(0);
    Ok((n, t.to_vec()))
}

#[derive(Clone, Copy)]
struct Crop {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

/// Part of a picture scaled to w x h as planes in the order blue, green, red, at the left of planes `full` wide.
fn resized(
    pic: &Picture,
    c: Crop,
    w: usize,
    h: usize,
    full: usize,
    f: impl Fn(f32, usize) -> f32,
) -> Vec<f32> {
    let steps = |n: usize, from: usize| -> Vec<(usize, usize, f32)> {
        (0..n)
            .map(|i| {
                let p =
                    ((i as f32 + 0.5) * from as f32 / n as f32 - 0.5).clamp(0.0, (from - 1) as f32);
                (p as usize, (p as usize + 1).min(from - 1), p.fract())
            })
            .collect()
    };
    let (xs, ys) = (steps(w, c.w), steps(h, c.h));
    let mut out = vec![0f32; 3 * h * full];
    for (y, &(y0, y1, fy)) in ys.iter().enumerate() {
        let (r0, r1) = ((c.y + y0) * pic.w + c.x, (c.y + y1) * pic.w + c.x);
        for (x, &(x0, x1, fx)) in xs.iter().enumerate() {
            for ch in 0..3 {
                let at = |i: usize| pic.rgb[i * 3 + 2 - ch] as f32;
                let top = at(r0 + x0) * (1.0 - fx) + at(r0 + x1) * fx;
                let low = at(r1 + x0) * (1.0 - fx) + at(r1 + x1) * fx;
                out[(ch * h + y) * full + x] = f(top * (1.0 - fy) + low * fy, ch);
            }
        }
    }
    out
}

struct Blob {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
}

/// Connected areas of the map that are text.
fn blobs(map: &[f32], w: usize, h: usize) -> Vec<Blob> {
    let mut seen = vec![false; w * h];
    let (mut out, mut todo) = (Vec::new(), Vec::new());
    for start in 0..w * h {
        if seen[start] || map[start] <= PIXEL_MIN {
            continue;
        }
        seen[start] = true;
        todo.push(start);
        let mut b = Blob {
            x0: w,
            y0: h,
            x1: 0,
            y1: 0,
        };
        let (mut sum, mut n) = (0.0, 0);
        while let Some(i) = todo.pop() {
            let (x, y) = (i % w, i / w);
            b = Blob {
                x0: b.x0.min(x),
                y0: b.y0.min(y),
                x1: b.x1.max(x + 1),
                y1: b.y1.max(y + 1),
            };
            sum += map[i];
            n += 1;
            for ny in y.saturating_sub(1)..(y + 2).min(h) {
                for nx in x.saturating_sub(1)..(x + 2).min(w) {
                    let j = ny * w + nx;
                    if !seen[j] && map[j] > PIXEL_MIN {
                        seen[j] = true;
                        todo.push(j);
                    }
                }
            }
        }
        if (b.x1 - b.x0).min(b.y1 - b.y0) >= 3 && sum / n as f32 >= LINE_MIN {
            out.push(b);
        }
    }
    out
}
