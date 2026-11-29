use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{LocalFree, HANDLE, NTSTATUS};
use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
use windows_sys::Win32::Security::{
    CreatePrivateObjectSecurityEx, DestroyPrivateObjectSecurity, EqualSid, GetAce,
    GetSecurityDescriptorControl, GetSecurityDescriptorDacl, GetSecurityDescriptorGroup,
    GetSecurityDescriptorOwner, GetSecurityDescriptorSacl, ACE_HEADER, ACL,
    DACL_SECURITY_INFORMATION, GENERIC_MAPPING, GROUP_SECURITY_INFORMATION,
    LABEL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
    SEF_AVOID_PRIVILEGE_CHECK, SEF_DACL_AUTO_INHERIT, SEF_SACL_AUTO_INHERIT, TOKEN_QUERY,
    UNPROTECTED_DACL_SECURITY_INFORMATION,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ALL_ACCESS, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::{
    child_names, native_status, node_kind, open_child, open_file_identity, NodeKind, OpenFor,
};
use crate::support::path::FilesystemObjectIdentity;

const SECURITY_FIELDS: u32 = OWNER_SECURITY_INFORMATION
    | GROUP_SECURITY_INFORMATION
    | DACL_SECURITY_INFORMATION
    | LABEL_SECURITY_INFORMATION;

/// Calculate the destination policy while the restored tree is still private, with
/// Windows doing the ACL inheritance for each level. Only this inventory may be
/// updated once its roots have been moved into place.
pub(super) struct DestinationPermissions {
    parent: Descriptor,
    objects: Vec<OwnedObject>,
}

struct OwnedObject {
    location: Location,
    identity: FilesystemObjectIdentity,
    security: Descriptor,
}

enum Location {
    Root(usize),
    Child { parent: usize, name: OsString },
}

impl DestinationPermissions {
    pub(super) fn prepare<'a>(
        parent: &File,
        roots: impl IntoIterator<Item = &'a File>,
    ) -> io::Result<Self> {
        let parent = Descriptor::read(parent)?;
        let token = current_token()?;
        let mut objects: Vec<OwnedObject> = Vec::new();
        for (root_index, root) in roots.into_iter().enumerate() {
            let mut pending = vec![(Location::Root(root_index), root.try_clone()?)];
            while let Some((location, file)) = pending.pop() {
                let policy = match location {
                    Location::Root(_) => &parent,
                    Location::Child { parent, .. } => &objects[parent].security,
                };
                let is_directory = node_kind(&file)? == NodeKind::Directory;
                let security = Descriptor::inherit(policy, &token, is_directory)?;
                let staged = Descriptor::read(&file)?;
                security.verify_copy_to(&staged)?;
                let index = objects.len();
                objects.push(OwnedObject {
                    location,
                    identity: open_file_identity(&file)?,
                    security,
                });
                if is_directory {
                    for name in child_names(&file)? {
                        let child = open_child(&file, &name, OpenFor::Move)?;
                        pending.push((
                            Location::Child {
                                parent: index,
                                name,
                            },
                            child,
                        ));
                    }
                }
            }
        }
        Ok(Self { parent, objects })
    }

    pub(super) fn check_parent(&self, parent: &File) -> io::Result<()> {
        if !self.parent.same_policy(&Descriptor::read(parent)?)? {
            return Err(io::Error::other(
                "the destination security descriptor changed during DT publication",
            ));
        }
        Ok(())
    }

    pub(super) fn apply<'a>(
        self,
        parent: &File,
        roots: impl IntoIterator<Item = &'a File>,
        keep: Option<&FilesystemObjectIdentity>,
    ) -> io::Result<Option<File>> {
        let roots: Vec<_> = roots.into_iter().collect();
        let keep_index = keep
            .map(|identity| {
                self.objects
                    .iter()
                    .position(|object| &object.identity == identity)
                    .ok_or_else(|| {
                        io::Error::other("the restored database is not in the permission inventory")
                    })
            })
            .transpose()?;
        let mut handles = Vec::with_capacity(self.objects.len());
        for object in &self.objects {
            let handle = match &object.location {
                Location::Root(index) => roots
                    .get(*index)
                    .ok_or_else(|| io::Error::other("missing DT permission root"))?
                    .try_clone()?,
                Location::Child { parent, name } => open_child(
                    handles.get(*parent).ok_or_else(|| {
                        io::Error::other("missing parent in the DT permission inventory")
                    })?,
                    name,
                    OpenFor::Move,
                )?,
            };
            if open_file_identity(&handle)? != object.identity {
                return Err(io::Error::other(
                    "a restored filesystem object changed before its permissions were applied",
                ));
            }
            node_kind(&handle)?;
            object
                .security
                .verify_copy_to(&Descriptor::read(&handle)?)?;
            handles.push(handle);
        }
        self.check_parent(parent)?;
        // Update descendants before their directories. Each call only touches one held
        // object, even if someone has added a file to a now-visible directory.
        for (object, handle) in self.objects.iter().zip(&handles).rev() {
            object.security.apply_to(handle)?;
        }
        self.check_parent(parent)?;
        Ok(keep_index.map(|index| handles.swap_remove(index)))
    }
}

enum Descriptor {
    Read(PSECURITY_DESCRIPTOR),
    Derived(PSECURITY_DESCRIPTOR),
}

impl Descriptor {
    fn read(file: &File) -> io::Result<Self> {
        let mut descriptor = null_mut();
        // SAFETY: the file handle is live and the output pointer refers to writable storage.
        let result = unsafe {
            GetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                SECURITY_FIELDS,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                &mut descriptor,
            )
        };
        if result != 0 {
            return Err(io::Error::from_raw_os_error(result as i32));
        }
        if descriptor.is_null() {
            return Err(io::Error::other("no file security descriptor was returned"));
        }
        Ok(Self::Read(descriptor))
    }

    fn inherit(parent: &Self, token: &OwnedHandle, directory: bool) -> io::Result<Self> {
        let mut descriptor = null_mut();
        let mapping = GENERIC_MAPPING {
            GenericRead: FILE_GENERIC_READ,
            GenericWrite: FILE_GENERIC_WRITE,
            GenericExecute: FILE_GENERIC_EXECUTE,
            GenericAll: FILE_ALL_ACCESS,
        };
        // SAFETY: the parent descriptor, token, mapping and writable output are live.
        let success = unsafe {
            CreatePrivateObjectSecurityEx(
                parent.as_ptr(),
                null_mut(),
                &mut descriptor,
                null(),
                directory.into(),
                SEF_DACL_AUTO_INHERIT | SEF_SACL_AUTO_INHERIT | SEF_AVOID_PRIVILEGE_CHECK,
                token.as_raw_handle(),
                &mapping,
            )
        };
        if success == 0 {
            return Err(io::Error::last_os_error());
        }
        if descriptor.is_null() {
            return Err(io::Error::other(
                "Windows could not derive inherited security",
            ));
        }
        Ok(Self::Derived(descriptor))
    }

    fn as_ptr(&self) -> PSECURITY_DESCRIPTOR {
        match *self {
            Self::Read(pointer) | Self::Derived(pointer) => pointer,
        }
    }

    fn same_policy(&self, other: &Self) -> io::Result<bool> {
        if self.control()? != other.control()? || !self.same_principals(other)? {
            return Ok(false);
        }
        let left = self.dacl()?;
        let right = other.dacl()?;
        Ok(left.is_some() == right.is_some()
            && same_aces(left, right)?
            && same_aces(self.integrity_label()?, other.integrity_label()?)?)
    }

    fn control(&self) -> io::Result<u16> {
        let mut control = 0;
        let mut revision = 0;
        // SAFETY: the descriptor is live and both output slots are writable.
        if unsafe { GetSecurityDescriptorControl(self.as_ptr(), &mut control, &mut revision) } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(control)
    }

    fn dacl(&self) -> io::Result<Option<&ACL>> {
        self.read_acl(GetSecurityDescriptorDacl)
    }

    fn integrity_label(&self) -> io::Result<Option<&ACL>> {
        // GetSecurityInfo returned only label information in the SACL.
        self.read_acl(GetSecurityDescriptorSacl)
    }

    fn read_acl(
        &self,
        get: unsafe extern "system" fn(
            PSECURITY_DESCRIPTOR,
            *mut i32,
            *mut *mut ACL,
            *mut i32,
        ) -> i32,
    ) -> io::Result<Option<&ACL>> {
        let mut acl = null_mut();
        let mut present = 0;
        let mut defaulted = 0;
        // SAFETY: this is either of the Windows ACL getters; the descriptor and writable
        // outputs are live. Any non-null ACL belongs to the descriptor.
        unsafe {
            if get(self.as_ptr(), &mut present, &mut acl, &mut defaulted) == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(acl.as_ref())
        }
    }

    fn verify_copy_to(&self, staged: &Self) -> io::Result<()> {
        if self.dacl()?.is_none() {
            return Err(io::Error::other(
                "Windows did not derive a destination DACL",
            ));
        }
        if !self.same_principals(staged)? {
            return Err(io::Error::other(
                "the restored object's owner or group differs from ordinary file creation",
            ));
        }
        if !same_aces(self.integrity_label()?, staged.integrity_label()?)? {
            return Err(io::Error::other(
                "the restored object's mandatory integrity label differs from the destination policy",
            ));
        }
        Ok(())
    }

    fn same_principals(&self, other: &Self) -> io::Result<bool> {
        for get_sid in [GetSecurityDescriptorOwner, GetSecurityDescriptorGroup] {
            let mut expected = null_mut();
            let mut actual = null_mut();
            let mut defaulted = 0;
            // SAFETY: both descriptors own their returned SID pointers; the local outputs
            // are writable, and EqualSid receives two non-null SIDs returned by Windows.
            unsafe {
                if get_sid(self.as_ptr(), &mut expected, &mut defaulted) == 0
                    || get_sid(other.as_ptr(), &mut actual, &mut defaulted) == 0
                {
                    return Err(io::Error::last_os_error());
                }
                if expected.is_null() || actual.is_null() || EqualSid(expected, actual) == 0 {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }
    fn apply_to(&self, file: &File) -> io::Result<()> {
        // SAFETY: the handle was opened with WRITE_DAC and both it and the descriptor
        // remain live. Unlike SetSecurityInfo, this sets only this object's DACL.
        native_status(unsafe {
            NtSetSecurityObject(
                file.as_raw_handle(),
                DACL_SECURITY_INFORMATION | UNPROTECTED_DACL_SECURITY_INFORMATION,
                self.as_ptr(),
            )
        })
    }
}

fn same_aces(left: Option<&ACL>, right: Option<&ACL>) -> io::Result<bool> {
    let count = |acl: Option<&ACL>| acl.map_or(0, |acl| acl.AceCount);
    if count(left) != count(right) {
        return Ok(false);
    }
    if let (Some(left), Some(right)) = (left, right) {
        for index in 0..left.AceCount {
            if ace(left, index)? != ace(right, index)? {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

fn ace(acl: &ACL, index: u16) -> io::Result<&[u8]> {
    let mut data = null_mut();
    // SAFETY: this ACL is owned by a live descriptor and data is a writable out pointer.
    unsafe {
        if GetAce(acl, index.into(), &mut data) == 0 {
            return Err(io::Error::last_os_error());
        }
        let header = data
            .cast::<ACE_HEADER>()
            .as_ref()
            .ok_or_else(|| io::Error::other("Windows returned no ACL entry"))?;
        Ok(std::slice::from_raw_parts(
            data.cast(),
            usize::from(header.AceSize),
        ))
    }
}
impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: each descriptor is owned here and freed once by its matching allocator.
        unsafe {
            match self {
                Self::Read(pointer) => {
                    LocalFree(*pointer);
                }
                Self::Derived(pointer) => {
                    DestroyPrivateObjectSecurity(pointer);
                }
            }
        }
    }
}

fn current_token() -> io::Result<OwnedHandle> {
    let mut handle = null_mut();
    // SAFETY: the pseudo-handle refers to the current process and the output is writable.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut handle) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: OpenProcessToken transferred ownership of a token handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtSetSecurityObject(
        handle: HANDLE,
        information: u32,
        descriptor: PSECURITY_DESCRIPTOR,
    ) -> NTSTATUS;
}
