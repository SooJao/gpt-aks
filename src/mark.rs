// GPT AKS's mark: a cat's face split down the middle, each half in the other's colours (aks:
// a reflection). Pure std, so build.rs includes this file for the exe icon and the window
// draws the same pixels.

/// `n` x `n` RGBA pixels (straight alpha), top row first.
pub fn aks_mark(n: usize) -> Vec<[u8; 4]> {
    const GOLD: [f32; 3] = [251., 218., 75.];
    const TEAL: [f32; 3] = [11., 74., 74.];
    // The left half of the face on a 100 x 100 tile; the right half mirrors it.
    let mut face = vec![[50., 86.], [50., 32.], [40., 32.], [22., 16.]];
    let curves: [[[f32; 2]; 4]; 2] = [
        [[22., 16.], [16., 30.], [14., 42.], [14., 54.]],
        [[14., 54.], [14., 74.], [28., 86.], [50., 86.]],
    ];
    for [a, b, c, d] in curves {
        for s in 1..=16 {
            let (t, u) = (s as f32 / 16., 1. - s as f32 / 16.);
            face.push([0, 1].map(|k| {
                u * u * u * a[k] + 3. * u * u * t * b[k] + 3. * u * t * t * c[k] + t * t * t * d[k]
            }));
        }
    }
    let in_face = |x: f32, y: f32| {
        let mut inside = false;
        for (i, &[ax, ay]) in face.iter().enumerate() {
            let [bx, by] = face[(i + 1) % face.len()];
            if (ay > y) != (by > y) && x < (bx - ax) * (y - ay) / (by - ay) + ax {
                inside = !inside
            }
        }
        inside
    };
    // Smooth edges: the average of 6 x 6 points in every pixel.
    const S: usize = 6;
    let step = 100. / (n * S) as f32;
    let mut out = Vec::with_capacity(n * n);
    for j in 0..n {
        for i in 0..n {
            let (mut sum, mut hits) = ([0f32; 3], 0f32);
            for k in 0..S * S {
                let x = ((i * S + k % S) as f32 + 0.5) * step;
                let y = ((j * S + k / S) as f32 + 0.5) * step;
                let left = x < 50.;
                let h = if left { x } else { 100. - x };
                // The tile: a rounded square.
                let (u, v) = ((24. - h).max(0.), (24. - y.min(100. - y)).max(0.));
                if u.hypot(v) > 24. {
                    continue;
                }
                // A thin edge in the other colour, or a half is lost on its own colour.
                let edge = u.hypot(v) > 20.;
                let eye = ((h - 34.) / 6.).hypot((y - 54.) / 8.) < 1.;
                let nose = y > 65. && y - 65. < h - 44.;
                let c = if left != (edge || in_face(h, y) && !eye && !nose) {
                    GOLD
                } else {
                    TEAL
                };
                hits += 1.;
                for q in 0..3 {
                    sum[q] += c[q]
                }
            }
            let c = sum.map(|v| (v / hits.max(1.)).round() as u8);
            let a = (hits / (S * S) as f32 * 255.).round() as u8;
            out.push([c[0], c[1], c[2], a]);
        }
    }
    out
}

/// The mark as an .ico file, at the sizes Windows asks for, each a 32-bit bitmap.
pub fn aks_ico() -> Vec<u8> {
    let sizes = [16usize, 24, 32, 48, 64, 128, 256];
    let images: Vec<Vec<u8>> = sizes
        .iter()
        .map(|&n| {
            let px = aks_mark(n);
            let mut img = vec![];
            for v in [40u32, n as u32, 2 * n as u32] {
                img.extend(v.to_le_bytes())
            }
            img.extend(1u16.to_le_bytes());
            img.extend(32u16.to_le_bytes());
            img.extend([0u8; 24]);
            for y in (0..n).rev() {
                for x in 0..n {
                    let [r, g, b, a] = px[y * n + x];
                    img.extend([b, g, r, a])
                }
            }
            img.resize(img.len() + n.div_ceil(32) * 4 * n, 0);
            img
        })
        .collect();
    let mut ico = vec![0, 0, 1, 0];
    ico.extend((sizes.len() as u16).to_le_bytes());
    let mut at = 6 + 16 * sizes.len();
    for (&n, img) in sizes.iter().zip(&images) {
        let b = if n >= 256 { 0 } else { n as u8 };
        ico.extend([b, b, 0, 0]);
        ico.extend(1u16.to_le_bytes());
        ico.extend(32u16.to_le_bytes());
        ico.extend((img.len() as u32).to_le_bytes());
        ico.extend((at as u32).to_le_bytes());
        at += img.len();
    }
    for img in &images {
        ico.extend(img)
    }
    ico
}

#[cfg(test)]
#[test]
fn mark_is_whole_at_every_size() {
    for n in [16, 24, 32, 38, 48, 256] {
        let px = aks_mark(n);
        assert_eq!(px.len(), n * n);
        assert_eq!(px[0][3], 0, "the corner is clear");
        assert_eq!(px[n / 2 * n + n / 2][3], 255, "the middle is solid");
    }
}
