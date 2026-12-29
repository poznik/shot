//! On-device Vision text recognition. No AppKit or main-thread work.

use objc2::AnyThread;
use objc2::rc::autoreleasepool;
use objc2_core_foundation::CFData;
use objc2_core_graphics::{
    CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage,
};
use objc2_foundation::{NSArray, NSDictionary, NSString};
use objc2_vision::{
    VNImageRequestHandler, VNRecognizeTextRequest, VNRequest, VNRequestTextRecognitionLevel,
};
use shot_core::image::BgrxView;

use crate::ocr::{RecognitionError, grayscale, languages};

/// Read a captured region on a worker thread. An empty string means no text was found.
pub fn recognize(image: BgrxView<'_>) -> Result<String, RecognitionError> {
    autoreleasepool(|_| {
        let request = VNRecognizeTextRequest::new();
        request.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
        // SAFETY: the initialized request is confined to this thread and not yet running.
        let supported = unsafe { request.supportedRecognitionLanguagesAndReturnError() }
            .map_err(|_| RecognitionError::Failed)?;
        let tags = languages(supported.iter().map(|tag| tag.to_string()))?;
        let tags: Vec<_> = tags.iter().map(|s| NSString::from_str(s)).collect();
        request.setRecognitionLanguages(&NSArray::from_retained_slice(&tags));
        request.setAutomaticallyDetectsLanguage(tags.len() > 1);
        // Preserve identifiers, error codes, URLs and command lines as read.
        request.setUsesLanguageCorrection(false);

        let data = CFData::from_bytes(&grayscale(image, 16_384)?);
        let provider = CGDataProvider::with_cf_data(Some(&data)).ok_or(RecognitionError::Failed)?;
        let space = CGColorSpace::new_device_gray().ok_or(RecognitionError::Failed)?;
        // SAFETY: provider owns exactly width * height grayscale bytes, no alpha or padding.
        // A null decode array asks CoreGraphics for its standard component mapping.
        let cg = unsafe {
            CGImage::new(
                image.width as usize,
                image.height as usize,
                8,
                8,
                image.width as usize,
                Some(&space),
                CGBitmapInfo::empty(),
                Some(&provider),
                std::ptr::null(),
                false,
                CGColorRenderingIntent::RenderingIntentDefault,
            )
        }
        .ok_or(RecognitionError::Failed)?;
        // SAFETY: the empty options dictionary contains no untyped auxiliary data. The image
        // remains immutable for the entire synchronous request.
        let handler = unsafe {
            VNImageRequestHandler::initWithCGImage_options(
                VNImageRequestHandler::alloc(),
                &cg,
                &NSDictionary::new(),
            )
        };
        handler
            .performRequests_error(&NSArray::<VNRequest>::from_slice(&[&request]))
            .map_err(|_| RecognitionError::Failed)?;
        let observations = request.results().ok_or(RecognitionError::Failed)?;
        let mut lines = Vec::new();
        for observation in &observations {
            if let Some(top) = observation.topCandidates(1).firstObject() {
                lines.push(top.string().to_string());
            }
        }
        Ok(lines.join("\n"))
    })
}
