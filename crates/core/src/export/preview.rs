//! Top-down height-shaded thumbnail built from the layer runs.

use image::{Rgba, RgbaImage};

use crate::slice::Layer;

const W: u32 = 400;
const H: u32 = 300;

pub(super) struct Preview {
    screen: [u32; 2],
    /// Index of the highest layer covering each cell, plus one.
    top: Vec<u32>,
    layers: u32,
}

impl Preview {
    pub(super) fn new(screen: [u32; 2]) -> Self {
        Preview {
            screen,
            top: vec![0; (W * H) as usize],
            layers: 0,
        }
    }

    pub(super) fn add(&mut self, layer: &Layer) {
        self.layers += 1;
        let [width, height] = self.screen.map(u64::from);
        let mut pos = 0u64;
        for run in &layer.runs {
            if run.value > 127 {
                let row = (pos / width * H as u64 / height) as u32;
                let x0 = (pos % width) * W as u64 / width;
                let x1 = (pos % width + run.len as u64 - 1) * W as u64 / width;
                for x in x0..=x1 {
                    self.top[(row * W) as usize + x as usize] = self.layers;
                }
            }
            pos += run.len as u64;
        }
    }

    pub(super) fn image(&self) -> RgbaImage {
        RgbaImage::from_fn(W, H, |x, y| match self.top[(y * W + x) as usize] {
            0 => Rgba([0, 0, 0, 255]),
            top => {
                let v = 80 + (175 * top as u64 / self.layers as u64) as u8;
                Rgba([v / 3, v, v, 255])
            }
        })
    }
}
