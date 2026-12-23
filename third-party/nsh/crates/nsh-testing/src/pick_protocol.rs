//! Conversions between [`nsh_core::picker`] types and their wire
//! representations in [`nsh_dev::protocol`].

use std::time::UNIX_EPOCH;

#[cfg(feature = "agent")]
use nsh_core::{ImageData, geometry::Size};
use nsh_core::{
    file_dialog::FileFilter,
    geometry::{DevicePixels, Percentage},
    picker::{FilePickRequest, Pick, PickFormat, PickRequest, PickedFile, PickedStatus},
};
#[cfg(feature = "agent")]
use nsh_dev::protocol::TestPickFilter;
use nsh_dev::protocol::{TestPick, TestPickFormat, TestPickedFile};

#[cfg(feature = "agent")]
pub(crate) fn to_wire_pick(pick: &Pick) -> TestPick {
    match pick {
        Pick::Images(request) => TestPick::Images {
            limit: request.limit,
            max_dimension: request.max_dimension.map(|d| d.0),
            quality: request.quality.map(|q| q.0),
            format: match request.format {
                PickFormat::Compatible => TestPickFormat::Compatible,
                PickFormat::Current => TestPickFormat::Current,
            },
        },
        Pick::Files(request) => TestPick::Files {
            limit: request.limit,
            filters: request
                .filters
                .iter()
                .map(|filter| TestPickFilter::new(&filter.name, &filter.extensions))
                .collect(),
            max_size: request.max_size,
        },
    }
}

pub(crate) fn from_wire_pick(pick: TestPick) -> Pick {
    match pick {
        TestPick::Images {
            limit,
            max_dimension,
            quality,
            format,
        } => {
            let mut request = PickRequest::default();
            request.limit = limit;
            request.max_dimension = max_dimension.map(DevicePixels);
            request.quality = quality.map(Percentage);
            request.format = match format {
                TestPickFormat::Compatible => PickFormat::Compatible,
                TestPickFormat::Current => PickFormat::Current,
            };
            Pick::Images(request)
        }
        TestPick::Files {
            limit,
            filters,
            max_size,
        } => {
            let mut request = FilePickRequest::default();
            request.limit = limit;
            request.filters = filters
                .into_iter()
                .map(|filter| FileFilter::new(filter.name, filter.extensions))
                .collect();
            request.max_size = max_size;
            Pick::Files(request)
        }
    }
}

pub(crate) fn to_wire_picked_file(file: &PickedFile) -> TestPickedFile {
    let mut wire = TestPickedFile::new(&file.name, &file.mime, file.data.bytes().to_vec());
    wire.width = file.size.width.0;
    wire.height = file.size.height.0;
    wire.last_modified_ms = file
        .last_modified
        .map(|at| match at.duration_since(UNIX_EPOCH) {
            Ok(since) => since.as_secs_f64() * 1000.0,
            Err(before) => -before.duration().as_secs_f64() * 1000.0,
        });
    wire.len = file.len;
    wire.too_large = file.status == PickedStatus::TooLarge;
    wire
}

#[cfg(feature = "agent")]
pub(crate) fn from_wire_picked_file(wire: TestPickedFile) -> PickedFile {
    let mut file = PickedFile::default();
    file.name = wire.name;
    file.mime = wire.mime;
    file.data = ImageData::new(wire.data);
    file.size = Size::new(DevicePixels(wire.width), DevicePixels(wire.height));
    file.last_modified = wire.last_modified_ms.and_then(crate::duration::system_time);
    file.len = wire.len;
    file.status = if wire.too_large {
        PickedStatus::TooLarge
    } else {
        PickedStatus::Read
    };
    file
}
