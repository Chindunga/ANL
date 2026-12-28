use super::ToRgb;
use super::icc::CMYK;

#[derive(Debug, Clone)]
pub(crate) struct DeviceCmyk;

impl ToRgb for DeviceCmyk {
    fn convert(&self, input: &[u8], output: &mut [u8]) -> Option<()> {
        CMYK.as_ref()?.convert(input, output);
        Some(())
    }
}
