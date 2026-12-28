//! AuroraOS: what the standard library's numbers can do and `core`'s cannot, by libm.
#[allow(missing_docs, dead_code)]
pub(crate) trait Real: Sized {
    fn sqrt(self) -> Self; fn sin(self) -> Self; fn cos(self) -> Self; fn atan2(self, o: Self) -> Self;
    fn powf(self, e: Self) -> Self; fn powi(self, e: i32) -> Self; fn ln(self) -> Self; fn log10(self) -> Self; fn log2(self) -> Self;
    fn floor(self) -> Self; fn ceil(self) -> Self; fn round(self) -> Self; fn trunc(self) -> Self; fn exp(self) -> Self; fn hypot(self, o: Self) -> Self;
    fn rem_euclid(self, o: Self) -> Self; fn mul_add(self, a: Self, b: Self) -> Self; fn fract(self) -> Self; fn tan(self) -> Self;
}
macro_rules! real { ($t:ty: $sqrt:ident $sin:ident $cos:ident $atan2:ident $pow:ident $ln:ident $log10:ident $log2:ident $floor:ident $ceil:ident $round:ident $trunc:ident $exp:ident $hypot:ident $tan:ident) => {
    impl Real for $t {
        #[inline] fn sqrt(self) -> $t { libm::$sqrt(self) }
        #[inline] fn sin(self) -> $t { libm::$sin(self) }
        #[inline] fn cos(self) -> $t { libm::$cos(self) }
        #[inline] fn tan(self) -> $t { libm::$tan(self) }
        #[inline] fn atan2(self, o: $t) -> $t { libm::$atan2(self, o) }
        #[inline] fn powf(self, e: $t) -> $t { libm::$pow(self, e) }
        #[inline] fn powi(self, e: i32) -> $t { libm::$pow(self, e as $t) }
        #[inline] fn ln(self) -> $t { libm::$ln(self) }
        #[inline] fn log10(self) -> $t { libm::$log10(self) }
        #[inline] fn log2(self) -> $t { libm::$log2(self) }
        #[inline] fn floor(self) -> $t { libm::$floor(self) }
        #[inline] fn ceil(self) -> $t { libm::$ceil(self) }
        #[inline] fn round(self) -> $t { libm::$round(self) }
        #[inline] fn trunc(self) -> $t { libm::$trunc(self) }
        #[inline] fn exp(self) -> $t { libm::$exp(self) }
        #[inline] fn hypot(self, o: $t) -> $t { libm::$hypot(self, o) }
        #[inline] fn rem_euclid(self, o: $t) -> $t { let r = self % o; if r < 0.0 { r + if o < 0.0 { -o } else { o } } else { r } }
        #[inline] fn mul_add(self, a: $t, b: $t) -> $t { self * a + b }
        #[inline] fn fract(self) -> $t { self - libm::$trunc(self) }
    }
}; }
real!(f32: sqrtf sinf cosf atan2f powf logf log10f log2f floorf ceilf roundf truncf expf hypotf tanf);
real!(f64: sqrt sin cos atan2 pow log log10 log2 floor ceil round trunc exp hypot tan);
