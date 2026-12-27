//! AGX foundation: checked Vulkan-compatible version encoding and native resource descriptors.
//! Version bit layout adapted from Khronos Vulkan-Headers v1.3.290, vulkan_core.h.
//! Copyright 2015-2024 The Khronos Group Inc.
//! SPDX-License-Identifier: Apache-2.0
//! This module is not a Vulkan implementation or driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ApiVersion(u32);
impl ApiVersion {
    pub const fn new(variant: u32, major: u32, minor: u32, patch: u32) -> Option<Self> {
        if variant > 7 || major > 127 || minor > 1023 || patch > 4095 { return None; }
        Some(Self((variant << 29) | (major << 22) | (minor << 12) | patch))
    }
    pub const fn raw(self) -> u32 { self.0 }
    pub const fn parts(self) -> (u32,u32,u32,u32) {
        (self.0 >> 29, (self.0 >> 22) & 127, (self.0 >> 12) & 1023, self.0 & 4095)
    }
}
pub const API_VERSION: ApiVersion = ApiVersion(1 << 12);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format { Rgba8, Bgra8 }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error { InvalidExtent, Overflow, BudgetExceeded }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageDesc { pub width: u32, pub height: u32, pub format: Format }
impl ImageDesc {
    pub fn checked_bytes(self, budget: usize) -> Result<usize, Error> {
        if self.width == 0 || self.height == 0 { return Err(Error::InvalidExtent); }
        let bytes = (self.width as usize).checked_mul(self.height as usize)
            .and_then(|n| n.checked_mul(4)).ok_or(Error::Overflow)?;
        if bytes > budget { return Err(Error::BudgetExceeded); }
        Ok(bytes)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn version_roundtrip() {
        let v = ApiVersion::new(0,1,3,290).unwrap();
        assert_eq!(v.parts(), (0,1,3,290));
        assert!(ApiVersion::new(0,128,0,0).is_none());
    }
    #[test] fn image_budget() {
        let d = ImageDesc { width: 100, height: 100, format: Format::Bgra8 };
        assert_eq!(d.checked_bytes(40000), Ok(40000));
        assert_eq!(d.checked_bytes(39999), Err(Error::BudgetExceeded));
        assert_eq!(ImageDesc { width: 0, ..d }.checked_bytes(0), Err(Error::InvalidExtent));
    }
}
