// Vectors of floats, for the kernels the compiler does not vectorize well enough: NEON on the
// device, arrays with the same results to rounding elsewhere, so the tests run the same kernels.
//
// One is several registers. The A72 holds only a few vector instructions that wait for their
// operands, so a chain as long as the arctangent's runs one step at a time, at a third of what
// the core can do, unless the steps of several registers alternate. The slices are checked in
// debug builds only.

/// Registers in a vector, and floats.
const REGS: usize = if cfg!(target_arch = "aarch64") { 4 } else { 1 };
pub const LANES: usize = 4 * REGS;

#[cfg(target_arch = "aarch64")]
mod imp {
    use super::{LANES, REGS};
    use std::arch::aarch64::*;
    use std::array::from_fn;

    #[derive(Clone, Copy)]
    pub struct V([float32x4_t; REGS]);
    /// 32-bit integers, and the mask a comparison gives.
    #[derive(Clone, Copy)]
    pub struct I([int32x4_t; REGS]);

    // SAFETY, for all of it: NEON is part of every aarch64, and `ld` and `st` get a slice with
    // LANES values from `at` on, which their callers' loops keep to.
    #[inline(always)]
    pub fn dup(x: f32) -> V {
        unsafe { V([vdupq_n_f32(x); REGS]) }
    }
    #[inline(always)]
    pub fn ld(x: &[f32], at: usize) -> V {
        debug_assert!(at + LANES <= x.len());
        V(from_fn(|k| unsafe { vld1q_f32(x.as_ptr().add(at + 4 * k)) }))
    }
    #[inline(always)]
    pub fn st(x: &mut [f32], at: usize, v: V) {
        debug_assert!(at + LANES <= x.len());
        for (k, v) in v.0.into_iter().enumerate() {
            unsafe { vst1q_f32(x.as_mut_ptr().add(at + 4 * k), v) }
        }
    }
    #[inline(always)]
    pub fn ldi(x: &[i32], at: usize) -> I {
        debug_assert!(at + LANES <= x.len());
        I(from_fn(|k| unsafe { vld1q_s32(x.as_ptr().add(at + 4 * k)) }))
    }
    #[inline(always)]
    pub fn sti(x: &mut [i32], at: usize, v: I) {
        debug_assert!(at + LANES <= x.len());
        for (k, v) in v.0.into_iter().enumerate() {
            unsafe { vst1q_s32(x.as_mut_ptr().add(at + 4 * k), v) }
        }
    }
    impl V {
        /// The sums of neighbours: this one's, then `b`'s.
        #[inline(always)]
        pub fn pairs(self, b: V) -> V {
            let at = |k: usize| if k < REGS { self.0[k] } else { b.0[k - REGS] };
            V(from_fn(|k| unsafe { vpaddq_f32(at(2 * k), at(2 * k + 1)) }))
        }
        /// Every value twice, in two vectors.
        #[inline(always)]
        pub fn twice(self) -> (V, V) {
            let at = |k: usize| unsafe {
                let v = self.0[k / 2];
                if k % 2 == 0 { vzip1q_f32(v, v) } else { vzip2q_f32(v, v) }
            };
            (V(from_fn(at)), V(from_fn(|k| at(k + REGS))))
        }
        #[inline(always)]
        pub fn add(self, b: V) -> V {
            V(from_fn(|k| unsafe { vaddq_f32(self.0[k], b.0[k]) }))
        }
        #[inline(always)]
        pub fn sub(self, b: V) -> V {
            V(from_fn(|k| unsafe { vsubq_f32(self.0[k], b.0[k]) }))
        }
        #[inline(always)]
        pub fn mul(self, b: V) -> V {
            V(from_fn(|k| unsafe { vmulq_f32(self.0[k], b.0[k]) }))
        }
        /// self + a b
        #[inline(always)]
        pub fn fma(self, a: V, b: V) -> V {
            V(from_fn(|k| unsafe { vfmaq_f32(self.0[k], a.0[k], b.0[k]) }))
        }
        /// self - a b
        #[inline(always)]
        pub fn fms(self, a: V, b: V) -> V {
            V(from_fn(|k| unsafe { vfmsq_f32(self.0[k], a.0[k], b.0[k]) }))
        }
        #[inline(always)]
        pub fn min(self, b: V) -> V {
            V(from_fn(|k| unsafe { vminq_f32(self.0[k], b.0[k]) }))
        }
        #[inline(always)]
        pub fn max(self, b: V) -> V {
            V(from_fn(|k| unsafe { vmaxq_f32(self.0[k], b.0[k]) }))
        }
        #[inline(always)]
        pub fn abs(self) -> V {
            V(from_fn(|k| unsafe { vabsq_f32(self.0[k]) }))
        }
        /// 1 / self to about 1e-5, for self over 0: an estimate and two Newton steps, where a
        /// division holds up the pipe.
        #[inline(always)]
        pub fn recip(self) -> V {
            let e = V(from_fn(|k| unsafe { vrecpeq_f32(self.0[k]) }));
            let step = |e: V| V(from_fn(|k| unsafe { vrecpsq_f32(self.0[k], e.0[k]) }));
            let e = e.mul(step(e));
            e.mul(step(e))
        }
        #[inline(always)]
        pub fn over(self, b: V) -> I {
            I(from_fn(|k| unsafe { vreinterpretq_s32_u32(vcgtq_f32(self.0[k], b.0[k])) }))
        }
        #[inline(always)]
        pub fn int(self) -> I {
            I(from_fn(|k| unsafe { vcvtq_s32_f32(self.0[k]) }))
        }
        #[inline(always)]
        pub fn bits(self) -> I {
            I(from_fn(|k| unsafe { vreinterpretq_s32_f32(self.0[k]) }))
        }
        #[inline(always)]
        pub fn sum(self) -> f32 {
            self.0.into_iter().map(|v| unsafe { vaddvq_f32(v) }).sum()
        }
    }
    impl I {
        #[inline(always)]
        pub fn all(x: i32) -> I {
            unsafe { I([vdupq_n_s32(x); REGS]) }
        }
        #[inline(always)]
        pub fn add(self, b: I) -> I {
            I(from_fn(|k| unsafe { vaddq_s32(self.0[k], b.0[k]) }))
        }
        #[inline(always)]
        pub fn sub(self, b: I) -> I {
            I(from_fn(|k| unsafe { vsubq_s32(self.0[k], b.0[k]) }))
        }
        #[inline(always)]
        pub fn and(self, b: I) -> I {
            I(from_fn(|k| unsafe { vandq_s32(self.0[k], b.0[k]) }))
        }
        #[inline(always)]
        pub fn or(self, b: I) -> I {
            I(from_fn(|k| unsafe { vorrq_s32(self.0[k], b.0[k]) }))
        }
        #[inline(always)]
        pub fn xor(self, b: I) -> I {
            I(from_fn(|k| unsafe { veorq_s32(self.0[k], b.0[k]) }))
        }
        #[inline(always)]
        pub fn shl<const N: i32>(self) -> I {
            I(from_fn(|k| unsafe { vshlq_n_s32::<N>(self.0[k]) }))
        }
        #[inline(always)]
        pub fn shr<const N: i32>(self) -> I {
            I(from_fn(|k| unsafe { vshrq_n_s32::<N>(self.0[k]) }))
        }
        #[inline(always)]
        pub fn float(self) -> V {
            V(from_fn(|k| unsafe { vcvtq_f32_s32(self.0[k]) }))
        }
        #[inline(always)]
        pub fn as_float(self) -> V {
            V(from_fn(|k| unsafe { vreinterpretq_f32_s32(self.0[k]) }))
        }
        /// `a` where the mask is set, else `b`.
        #[inline(always)]
        pub fn pick(self, a: V, b: V) -> V {
            V(from_fn(|k| unsafe { vbslq_f32(vreinterpretq_u32_s32(self.0[k]), a.0[k], b.0[k]) }))
        }
    }
}

#[cfg(not(target_arch = "aarch64"))]
mod imp {
    use super::LANES;
    use std::array::from_fn;

    #[derive(Clone, Copy)]
    pub struct V([f32; LANES]);
    /// 32-bit integers, and the mask a comparison gives.
    #[derive(Clone, Copy)]
    pub struct I([i32; LANES]);

    pub fn dup(x: f32) -> V {
        V([x; LANES])
    }
    pub fn ld(x: &[f32], at: usize) -> V {
        V(from_fn(|i| x[at + i]))
    }
    pub fn st(x: &mut [f32], at: usize, v: V) {
        x[at..at + LANES].copy_from_slice(&v.0);
    }
    pub fn ldi(x: &[i32], at: usize) -> I {
        I(from_fn(|i| x[at + i]))
    }
    pub fn sti(x: &mut [i32], at: usize, v: I) {
        x[at..at + LANES].copy_from_slice(&v.0);
    }
    impl V {
        #[inline(always)]
        pub fn pairs(self, b: V) -> V {
            let at = |k: usize| if k < LANES { self.0[k] } else { b.0[k - LANES] };
            V(from_fn(|k| at(2 * k) + at(2 * k + 1)))
        }
        #[inline(always)]
        pub fn twice(self) -> (V, V) {
            (V(from_fn(|k| self.0[k / 2])), V(from_fn(|k| self.0[(k + LANES) / 2])))
        }
        pub fn add(self, b: V) -> V {
            V(from_fn(|i| self.0[i] + b.0[i]))
        }
        pub fn sub(self, b: V) -> V {
            V(from_fn(|i| self.0[i] - b.0[i]))
        }
        pub fn mul(self, b: V) -> V {
            V(from_fn(|i| self.0[i] * b.0[i]))
        }
        /// self + a b
        pub fn fma(self, a: V, b: V) -> V {
            V(from_fn(|i| self.0[i] + a.0[i] * b.0[i]))
        }
        /// self - a b
        pub fn fms(self, a: V, b: V) -> V {
            V(from_fn(|i| self.0[i] - a.0[i] * b.0[i]))
        }
        pub fn min(self, b: V) -> V {
            V(from_fn(|i| self.0[i].min(b.0[i])))
        }
        pub fn max(self, b: V) -> V {
            V(from_fn(|i| self.0[i].max(b.0[i])))
        }
        pub fn abs(self) -> V {
            V(self.0.map(f32::abs))
        }
        pub fn recip(self) -> V {
            V(self.0.map(|x| 1.0 / x))
        }
        pub fn over(self, b: V) -> I {
            I(from_fn(|i| -i32::from(self.0[i] > b.0[i])))
        }
        pub fn int(self) -> I {
            I(self.0.map(|x| x as i32))
        }
        pub fn bits(self) -> I {
            I(self.0.map(|x| x.to_bits() as i32))
        }
        pub fn sum(self) -> f32 {
            self.0.iter().sum()
        }
    }
    impl I {
        pub fn all(x: i32) -> I {
            I([x; LANES])
        }
        pub fn add(self, b: I) -> I {
            I(from_fn(|i| self.0[i].wrapping_add(b.0[i])))
        }
        pub fn sub(self, b: I) -> I {
            I(from_fn(|i| self.0[i].wrapping_sub(b.0[i])))
        }
        pub fn and(self, b: I) -> I {
            I(from_fn(|i| self.0[i] & b.0[i]))
        }
        pub fn or(self, b: I) -> I {
            I(from_fn(|i| self.0[i] | b.0[i]))
        }
        pub fn xor(self, b: I) -> I {
            I(from_fn(|i| self.0[i] ^ b.0[i]))
        }
        pub fn shl<const N: i32>(self) -> I {
            I(self.0.map(|x| x << N))
        }
        pub fn shr<const N: i32>(self) -> I {
            I(self.0.map(|x| x >> N))
        }
        pub fn float(self) -> V {
            V(self.0.map(|x| x as f32))
        }
        pub fn as_float(self) -> V {
            V(self.0.map(|x| f32::from_bits(x as u32)))
        }
        /// `a` where the mask is set, else `b`.
        pub fn pick(self, a: V, b: V) -> V {
            V(from_fn(|i| if self.0[i] != 0 { a.0[i] } else { b.0[i] }))
        }
    }
}

pub use imp::*;

const SIGN: i32 = i32::MIN;

/// atan2(y, x) to about 1e-5.
#[inline(always)]
pub fn atan2(y: V, x: V) -> V {
    let (ax, ay) = (x.abs(), y.abs());
    let a = ax.min(ay).mul(ax.max(ay).add(dup(1e-30)).recip());
    let s = a.mul(a);
    let p = dup(0.05265332).fma(s, dup(-0.01172120));
    let p = dup(-0.11643287).fma(s, p);
    let p = dup(0.19354346).fma(s, p);
    let p = dup(-0.33262347).fma(s, p);
    let r = a.mul(dup(0.99997726).fma(s, p));
    let r = ay.over(ax).pick(dup(std::f32::consts::FRAC_PI_2).sub(r), r);
    let r = dup(0.0).over(x).pick(dup(std::f32::consts::PI).sub(r), r);
    r.bits().or(y.bits().and(I::all(SIGN))).as_float()
}

/// Cosine and sine of a phase of 2^32 to a turn, to about 1e-4.
#[inline(always)]
pub fn cos_sin(phase: I) -> (V, V) {
    let quarter = phase.add(I::all(1 << 29)).shr::<30>();
    let x = phase.sub(quarter.shl::<30>()).float().mul(dup(std::f32::consts::PI / 2_147_483_648.0));
    let x2 = x.mul(x);
    let c = dup(1.0).fma(x2, dup(-0.499_97).fma(x2, dup(0.0409)));
    let s = x.mul(dup(1.0).fma(x2, dup(-0.166_65).fma(x2, dup(0.0081))));
    let odd = I::all(0).sub(quarter.and(I::all(1)));
    let sign = |q: I| q.shl::<30>().and(I::all(SIGN));
    let (a, b) = (odd.pick(s, c), odd.pick(c, s));
    (a.bits().xor(sign(quarter.add(I::all(1)))).as_float(), b.bits().xor(sign(quarter)).as_float())
}

/// Eight samples of interleaved I,Q, sample n turned by j^n, to floats that are `x / 8192`.
#[cfg(target_arch = "aarch64")]
#[inline(always)]
pub fn quarter_turn(x: &[i16; 16], re: &mut [f32; 8], im: &mut [f32; 8]) {
    use std::arch::aarch64::*;
    // SAFETY: NEON is part of every aarch64, and the arrays have the lengths read and written
    unsafe {
        let odd = vreinterpretq_u16_u32(vdupq_n_u32(0xffff_0000));
        // (r, i), (-i, r), (-r, -i), (i, -r): swapped at the odd ones, then the signs
        let minus_re = vreinterpretq_s16_u64(vdupq_n_u64(0x0000_ffff_ffff_0000));
        let minus_im = vreinterpretq_s16_u64(vdupq_n_u64(0xffff_ffff_0000_0000));
        let v = vld2q_s16(x.as_ptr());
        for (a, b, minus, out) in [(v.1, v.0, minus_re, re), (v.0, v.1, minus_im, im)] {
            let v = vbslq_s16(odd, a, b);
            let v = vqsubq_s16(veorq_s16(v, minus), minus);
            vst1q_f32(out.as_mut_ptr(), vcvtq_n_f32_s32::<13>(vmovl_s16(vget_low_s16(v))));
            vst1q_f32(out.as_mut_ptr().add(4), vcvtq_n_f32_s32::<13>(vmovl_high_s16(v)));
        }
    }
}

#[cfg(not(target_arch = "aarch64"))]
#[inline(always)]
pub fn quarter_turn(x: &[i16; 16], re: &mut [f32; 8], im: &mut [f32; 8]) {
    for k in 0..8 {
        let (r, i) = (f32::from(x[2 * k]) / 8192.0, f32::from(x[2 * k + 1]) / 8192.0);
        (re[k], im[k]) = [(r, i), (-i, r), (-r, -i), (i, -r)][k % 4];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn angles_and_turns_are_right_all_around() {
        for n in 1..4000 {
            let a = (n as f32 / 4000.0 - 0.5) * 2.0 * std::f32::consts::PI;
            let mut out = [0.0; LANES];
            st(&mut out, 0, atan2(dup(3.0 * a.sin()), dup(3.0 * a.cos())));
            assert!((out[0] - a).abs() < 1e-3, "{a}: {}", out[0]);
            let (c, s) = cos_sin(ldi(&[(f64::from(a) / std::f64::consts::PI * 2_147_483_648.0) as i32; LANES], 0));
            st(&mut out, 0, c);
            assert!((out[0] - a.cos()).abs() < 1e-3, "cos {a}: {}", out[0]);
            st(&mut out, 0, s);
            assert!((out[0] - a.sin()).abs() < 1e-3, "sin {a}: {}", out[0]);
        }
    }

    #[test]
    fn pairs_and_twice_keep_the_order() {
        let x: Vec<f32> = (0..2 * LANES).map(|n| n as f32).collect();
        let mut out = vec![0.0; 2 * LANES];
        st(&mut out, 0, ld(&x, 0).pairs(ld(&x, LANES)));
        assert!((0..LANES).all(|k| out[k] == (4 * k + 1) as f32), "{out:?}");
        let (a, b) = ld(&x, 0).twice();
        st(&mut out, 0, a);
        st(&mut out, LANES, b);
        assert!((0..2 * LANES).all(|k| out[k] == (k / 2) as f32), "{out:?}");
    }
}
