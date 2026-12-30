//! Scheduling hints only. Never use a disk number to identify a registration.
use std::{
    fs::{File, OpenOptions},
    mem::offset_of,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::{Component, Path, Prefix},
    ptr,
};
use windows_sys::Win32::Storage::FileSystem::IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS;
use windows_sys::Win32::System::{
    IO::DeviceIoControl,
    Ioctl::{
        DEVICE_SEEK_PENALTY_DESCRIPTOR, IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery,
        STORAGE_PROPERTY_QUERY, StorageDeviceSeekPenaltyProperty, VOLUME_DISK_EXTENTS,
    },
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum IndexDrive {
    Disk {
        number: u32,
        parallel: bool,
    },
    Server(String),
    #[default]
    Unknown,
}

impl IndexDrive {
    pub fn letter(path: &Path) -> Option<u8> {
        super::letter(path)
    }

    // Use only the spelling in the registration. No name resolution or
    // network requests on the manager thread.
    pub fn unc(path: &Path) -> Self {
        if let Some(Component::Prefix(prefix)) = path.components().next()
            && let Prefix::UNC(host, share) | Prefix::VerbatimUNC(host, share) = prefix.kind()
            && !share.is_empty()
            && let Some(host) = host.to_str()
            && !host.is_empty()
        {
            return Self::Server(host.to_lowercase());
        }
        Self::Unknown
    }

    pub fn conflicts(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Disk { number: a, .. }, Self::Disk { number: b, .. }) => a == b,
            (Self::Disk { .. }, _) | (_, Self::Disk { .. }) => false,
            (Self::Server(a), Self::Server(b)) => a == b,
            // An unidentified drive letter could map to any of the shares.
            _ => true,
        }
    }

    // A disconnected mapping can block even GetDriveType. Call on a worker.
    pub fn probe(letter: u8) -> Self {
        if !letter.is_ascii_uppercase() || !super::fixed(letter) {
            return Self::default();
        }
        // Zero desired access permits metadata queries without opening the
        // volume for data access or requiring administrator privileges.
        let Ok(volume) = OpenOptions::new()
            .access_mode(0)
            .open(format!(r"\\.\{}:", char::from(letter)))
        else {
            return Self::default();
        };
        let mut extents = VOLUME_DISK_EXTENTS::default();
        let mut bytes = 0;
        // SAFETY: synchronous request on a live volume. The fixed-size
        // buffer holds one extent. Spanned or truncated results fall back.
        let ok = unsafe {
            DeviceIoControl(
                volume.as_raw_handle(),
                IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
                ptr::null(),
                0,
                (&raw mut extents).cast(),
                size_of_val(&extents) as u32,
                &mut bytes,
                ptr::null_mut(),
            )
        };
        if ok == 0 || bytes < size_of_val(&extents) as u32 || extents.NumberOfDiskExtents != 1 {
            return Self::default();
        }
        Self::Disk {
            number: extents.Extents[0].DiskNumber,
            parallel: no_seek_penalty(&volume),
        }
    }
}

fn no_seek_penalty(volume: &File) -> bool {
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceSeekPenaltyProperty,
        QueryType: PropertyStandardQuery,
        ..Default::default()
    };
    let mut output = [0u8; size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>()];
    let mut bytes = 0;
    // SAFETY: input and output live through the synchronous call. Only an
    // explicit false in a complete descriptor opts into concurrent reads.
    let ok = unsafe {
        DeviceIoControl(
            volume.as_raw_handle(),
            IOCTL_STORAGE_QUERY_PROPERTY,
            (&raw const query).cast(),
            size_of_val(&query) as u32,
            output.as_mut_ptr().cast(),
            output.len() as u32,
            &mut bytes,
            ptr::null_mut(),
        )
    };
    ok != 0
        && bytes as usize >= output.len()
        && output[offset_of!(DEVICE_SEEK_PENALTY_DESCRIPTOR, IncursSeekPenalty)] == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "reports device scheduling hints for the current PC"]
    fn inspect_index_drives() {
        for path in crate::platform::index::fixed_roots() {
            if let Some(letter) = IndexDrive::letter(&path) {
                println!("{}: {:?}", char::from(letter), IndexDrive::probe(letter));
            }
        }
    }
}
