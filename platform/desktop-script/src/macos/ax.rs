/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

//! Safe wrappers over the Accessibility calls the engine needs.

use std::ffi::c_void;
use std::ptr::{self, NonNull};

use crate::desktop::Permit;

use objc2_application_services::{
    AXCopyMultipleAttributeOptions, AXError, AXIsProcessTrusted, AXUIElement, AXValue, AXValueType,
};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDate, CFNumber, CFRange, CFRetained, CFString, CFType, CGPoint, CGRect,
    CGSize, kCFAbsoluteTimeIntervalSince1970,
};

/// One element of an app's Accessibility tree.
#[derive(Clone, Debug)]
pub struct Element(CFRetained<AXUIElement>);

// SAFETY: an AXUIElement is an immutable token (process, identifier). Every call on it is a Mach
// message to the app, and Core Foundation reference counts are atomic.
unsafe impl Send for Element {}
// SAFETY: see above.
unsafe impl Sync for Element {}

impl PartialEq for Element {
    fn eq(&self, other: &Self) -> bool {
        let (a, b): (&CFType, &CFType) = (&self.0, &other.0);
        a == b
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AxFailure {
    /// The element is gone.
    Gone,
    /// The app did not answer in time, or is still starting or already quitting.
    NoAnswer,
    /// The element has no such attribute or action, or refuses it.
    Refused,
}

fn check(error: AXError) -> Result<(), AxFailure> {
    match error {
        AXError::Success => Ok(()),
        AXError::InvalidUIElement => Err(AxFailure::Gone),
        AXError::CannotComplete => Err(AxFailure::NoAnswer),
        _ => Err(AxFailure::Refused),
    }
}

/// A list of attributes to fetch in one round trip.
pub struct Attributes(CFRetained<CFArray<CFString>>);

// SAFETY: an immutable array of immutable strings.
unsafe impl Send for Attributes {}

impl Attributes {
    pub fn new(names: &[&str]) -> Self {
        let names: Vec<_> = names.iter().map(|name| CFString::from_str(name)).collect();
        Self(CFArray::from_retained_objects(&names))
    }
}

/// An attribute value as the app sent it. Attributes the element lacks arrive as an error value,
/// which reads as absent through every accessor.
pub struct Raw(CFRetained<CFType>);

impl Raw {
    pub fn text(&self) -> Option<String> {
        self.0.downcast_ref::<CFString>().map(CFString::to_string)
    }

    pub fn flag(&self) -> Option<bool> {
        self.0.downcast_ref::<CFBoolean>().map(CFBoolean::as_bool)
    }

    pub fn number(&self) -> Option<f64> {
        self.0.downcast_ref::<CFNumber>().and_then(CFNumber::as_f64)
    }

    /// A moment, in seconds since 1970.
    pub fn date(&self) -> Option<f64> {
        // SAFETY: a constant of Core Foundation.
        self.0
            .downcast_ref::<CFDate>()
            .map(|date| date.absolute_time() + unsafe { kCFAbsoluteTimeIntervalSince1970 })
    }

    pub fn rect(&self) -> Option<CGRect> {
        let value = self.0.downcast_ref::<AXValue>()?;
        let mut rect = CGRect::default();
        // SAFETY: the pointer is a valid CGRect, and the call checks that the value holds one.
        unsafe {
            value.value(
                AXValueType::CGRect,
                NonNull::from(&mut rect).cast::<c_void>(),
            )
        }
        .then_some(rect)
    }

    pub fn element(&self) -> Option<Element> {
        self.0.clone().downcast::<AXUIElement>().ok().map(Element)
    }

    pub fn elements(&self) -> Vec<Element> {
        let Some(array) = self.0.downcast_ref::<CFArray>() else {
            return Vec::new();
        };
        // SAFETY: Accessibility arrays hold Core Foundation objects.
        let array: &CFArray<CFType> = unsafe { array.cast_unchecked() };
        array
            .iter()
            .filter_map(|item| item.downcast::<AXUIElement>().ok().map(Element))
            .collect()
    }
}

impl Element {
    pub fn app(pid: i32) -> Self {
        // SAFETY: creating the token does not touch the process.
        Self(unsafe { AXUIElement::new_application(pid) })
    }

    /// # Safety
    /// `raw` must point to a live AXUIElement.
    pub unsafe fn from_raw(raw: NonNull<AXUIElement>) -> Self {
        // SAFETY: guaranteed by the caller.
        Self(unsafe { CFRetained::retain(raw) })
    }

    pub fn raw(&self) -> &AXUIElement {
        &self.0
    }

    /// The process that the element belongs to. The element itself says it, without a round trip.
    pub fn pid(&self) -> Option<i32> {
        let mut pid: libc::pid_t = 0;
        // SAFETY: writes the process id to a valid out pointer.
        let error = unsafe { self.0.pid(NonNull::from(&mut pid)) };
        (error == AXError::Success).then_some(pid)
    }

    /// Fetches several attributes in one round trip, in the order given.
    pub fn fetch(&self, attributes: &Attributes) -> Result<Vec<Raw>, AxFailure> {
        let mut out: *const CFArray = ptr::null();
        // SAFETY: `out` receives an array we own when the call succeeds.
        let error = unsafe {
            let names: &CFArray = attributes.0.as_opaque();
            self.0.copy_multiple_attribute_values(
                names,
                AXCopyMultipleAttributeOptions(0),
                NonNull::from(&mut out),
            )
        };
        check(error)?;
        let out = NonNull::new(out.cast_mut()).ok_or(AxFailure::Refused)?;
        // SAFETY: a copied array with a +1 retain count, holding Core Foundation objects.
        let values: CFRetained<CFArray<CFType>> =
            unsafe { CFRetained::cast_unchecked(CFRetained::from_raw(out)) };
        Ok(values.iter().map(Raw).collect())
    }

    pub fn get(&self, attribute: &str) -> Result<Raw, AxFailure> {
        let mut out: *const CFType = ptr::null();
        // SAFETY: `out` receives an object we own when the call succeeds.
        let error = unsafe {
            self.0
                .copy_attribute_value(&CFString::from_str(attribute), NonNull::from(&mut out))
        };
        check(error)?;
        let out = NonNull::new(out.cast_mut()).ok_or(AxFailure::Refused)?;
        // SAFETY: a copied object with a +1 retain count.
        Ok(Raw(unsafe { CFRetained::from_raw(out) }))
    }

    /// Asks an app whose tree is built only on request to build it. This changes nothing that
    /// the app shows.
    pub fn show_tree(&self) {
        for attribute in ["AXManualAccessibility", "AXEnhancedUserInterface"] {
            let _ = self.set(attribute, CFBoolean::new(true));
        }
    }

    pub fn set_flag(&self, attribute: &str, value: bool, _: &Permit) -> Result<(), AxFailure> {
        self.set(attribute, CFBoolean::new(value))
    }

    pub fn set_number(&self, attribute: &str, value: f64, _: &Permit) -> Result<(), AxFailure> {
        self.set(attribute, &CFNumber::new_f64(value))
    }

    pub fn set_text(&self, attribute: &str, value: &str, _: &Permit) -> Result<(), AxFailure> {
        self.set(attribute, &CFString::from_str(value))
    }

    pub fn set_range(
        &self,
        attribute: &str,
        location: usize,
        length: usize,
        _: &Permit,
    ) -> Result<(), AxFailure> {
        let mut range = CFRange {
            location: location as isize,
            length: length as isize,
        };
        // SAFETY: the pointer is a valid CFRange, which is what the type says it is.
        let value = unsafe {
            AXValue::new(
                AXValueType::CFRange,
                NonNull::from(&mut range).cast::<c_void>(),
            )
        }
        .ok_or(AxFailure::Refused)?;
        self.set(attribute, &value)
    }

    /// Sets a moment, given in seconds since 1970.
    pub fn set_date(&self, attribute: &str, seconds: f64, _: &Permit) -> Result<(), AxFailure> {
        // SAFETY: a constant of Core Foundation.
        let date = CFDate::new(None, seconds - unsafe { kCFAbsoluteTimeIntervalSince1970 })
            .ok_or(AxFailure::Refused)?;
        self.set(attribute, &date)
    }

    pub fn set_point(&self, attribute: &str, x: f64, y: f64, _: &Permit) -> Result<(), AxFailure> {
        let mut point = CGPoint { x, y };
        // SAFETY: the pointer is a valid CGPoint, which is what the type says it is.
        let value = unsafe {
            AXValue::new(
                AXValueType::CGPoint,
                NonNull::from(&mut point).cast::<c_void>(),
            )
        }
        .ok_or(AxFailure::Refused)?;
        self.set(attribute, &value)
    }

    pub fn set_size(
        &self,
        attribute: &str,
        width: f64,
        height: f64,
        _: &Permit,
    ) -> Result<(), AxFailure> {
        let mut size = CGSize { width, height };
        // SAFETY: the pointer is a valid CGSize, which is what the type says it is.
        let value = unsafe {
            AXValue::new(
                AXValueType::CGSize,
                NonNull::from(&mut size).cast::<c_void>(),
            )
        }
        .ok_or(AxFailure::Refused)?;
        self.set(attribute, &value)
    }

    pub fn set_elements(
        &self,
        attribute: &str,
        value: &[&Element],
        _: &Permit,
    ) -> Result<(), AxFailure> {
        let value: Vec<&AXUIElement> = value.iter().map(|element| &*element.0).collect();
        self.set(attribute, &CFArray::from_objects(&value))
    }

    fn set(&self, attribute: &str, value: &CFType) -> Result<(), AxFailure> {
        // SAFETY: both arguments are valid objects; a wrong type is an error, not undefined.
        check(unsafe {
            self.0
                .set_attribute_value(&CFString::from_str(attribute), value)
        })
    }

    pub fn is_settable(&self, attribute: &str) -> bool {
        let mut settable = 0u8;
        // SAFETY: `settable` is a valid out pointer.
        let error = unsafe {
            self.0
                .is_attribute_settable(&CFString::from_str(attribute), NonNull::from(&mut settable))
        };
        error == AXError::Success && settable != 0
    }

    pub fn perform(&self, action: &str, _: &Permit) -> Result<(), AxFailure> {
        // SAFETY: the action name is a valid string; an unknown one is an error.
        check(unsafe { self.0.perform_action(&CFString::from_str(action)) })
    }

    pub fn actions(&self) -> Vec<String> {
        let mut out: *const CFArray = ptr::null();
        // SAFETY: `out` receives an array we own when the call succeeds.
        let error = unsafe { self.0.copy_action_names(NonNull::from(&mut out)) };
        let Some(out) = NonNull::new(out.cast_mut()).filter(|_| error == AXError::Success) else {
            return Vec::new();
        };
        // SAFETY: a copied array with a +1 retain count, holding strings.
        let names: CFRetained<CFArray<CFString>> =
            unsafe { CFRetained::cast_unchecked(CFRetained::from_raw(out)) };
        names.iter().map(|name| name.to_string()).collect()
    }

    /// How long a call on this element may wait for the app.
    pub fn set_timeout(&self, seconds: f32) {
        // SAFETY: plain setter on a valid element.
        unsafe { self.0.set_messaging_timeout(seconds) };
    }
}

/// How long any Accessibility call may wait for its app, unless the element has its own limit.
pub fn set_default_timeout(seconds: f32) {
    // SAFETY: plain setter; on the system-wide element it applies to the whole process.
    unsafe { AXUIElement::new_system_wide().set_messaging_timeout(seconds) };
}

pub fn is_trusted() -> bool {
    // SAFETY: takes no arguments.
    unsafe { AXIsProcessTrusted() }
}
