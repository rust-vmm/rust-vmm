// Copyright © 2020, Oracle and/or its affiliates.
// Copyright (c) 2019 Intel Corporation. All rights reserved.
// Copyright 2018 Amazon.com, Inc. or its affiliates. All Rights Reserved.
//
// Copyright 2017 The Chromium OS Authors. All rights reserved.
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE-BSD-3-Clause file.
//
// SPDX-License-Identifier: Apache-2.0 AND BSD-3-Clause

//! Traits and structs for loading elf image kernels into guest memory.

#![cfg(feature = "elf")]

use std::fmt;
use std::io::{Read, Seek, SeekFrom};
use std::mem;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
use std::result;

use vm_memory::{
    Address, ByteValued, Bytes, GuestAddress, GuestMemoryBackend, GuestUsize, ReadVolatile,
};

use crate::loader::{Error as KernelLoaderError, KernelLoader, KernelLoaderResult, Result};
use crate::loader_gen::elf;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub use crate::loader_gen::start_info;

// SAFETY: The layout of the structure is fixed and can be initialized by
// reading its content from byte array.
unsafe impl ByteValued for elf::Elf64_Ehdr {}

// SAFETY: The layout of the structure is fixed and can be initialized by
// reading its content from byte array.
unsafe impl ByteValued for elf::Elf64_Nhdr {}

// SAFETY: The layout of the structure is fixed and can be initialized by
// reading its content from byte array.
unsafe impl ByteValued for elf::Elf64_Phdr {}

#[derive(Debug, PartialEq, Eq)]
/// Elf kernel loader errors.
pub enum Error {
    /// Invalid alignment.
    Align,
    /// Loaded big endian binary on a little endian platform.
    BigEndianElfOnLittle,
    /// Invalid ELF magic number.
    InvalidElfMagicNumber,
    /// Invalid program header size.
    InvalidProgramHeaderSize,
    /// Invalid program header offset.
    InvalidProgramHeaderOffset,
    /// Invalid program header address.
    InvalidProgramHeaderAddress,
    /// Invalid entry address.
    InvalidEntryAddress,
    /// Loaded little endian binary on a big endian platform.
    LittleEndianElfOnBig,
    /// Overflow occurred during an arithmetic operation.
    Overflow,
    /// Unable to read ELF header.
    ReadElfHeader,
    /// Unable to read kernel image.
    ReadKernelImage,
    /// Unable to read program header.
    ReadProgramHeader,
    /// Unable to seek to kernel start.
    SeekKernelStart,
    /// Unable to seek to ELF start.
    SeekElfStart,
    /// Unable to seek to program header.
    SeekProgramHeader,
    /// Unable to seek to note header.
    SeekNoteHeader,
    /// Unable to read note header.
    ReadNoteHeader,
    /// Invalid PVH note.
    InvalidPvhNote,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let desc = match self {
            Error::Align => "Invalid alignment",
            Error::BigEndianElfOnLittle => {
                "Trying to load big-endian binary on little-endian machine"
            }
            Error::InvalidElfMagicNumber => "Invalid Elf magic number",
            Error::InvalidProgramHeaderSize => "Invalid program header size",
            Error::InvalidProgramHeaderOffset => "Invalid program header offset",
            Error::InvalidProgramHeaderAddress => "Invalid Program Header Address",
            Error::InvalidEntryAddress => "Invalid entry address",
            Error::LittleEndianElfOnBig => {
                "Trying to load little-endian binary on big-endian machine"
            }
            Error::Overflow => "Overflow occurred during an arithmetic operation",
            Error::ReadElfHeader => "Unable to read elf header",
            Error::ReadKernelImage => "Unable to read kernel image",
            Error::ReadProgramHeader => "Unable to read program header",
            Error::SeekKernelStart => "Unable to seek to kernel start",
            Error::SeekElfStart => "Unable to seek to elf start",
            Error::SeekProgramHeader => "Unable to seek to program header",
            Error::SeekNoteHeader => "Unable to seek to note header",
            Error::ReadNoteHeader => "Unable to read note header",
            Error::InvalidPvhNote => "Invalid PVH note header",
        };

        write!(f, "Kernel Loader: {}", desc)
    }
}

impl std::error::Error for Error {}

#[derive(Clone, Default, Copy, Debug, PartialEq, Eq)]
/// Availability of PVH entry point in the kernel, which allows the VMM
/// to use the PVH boot protocol to start guests.
pub enum PvhBootCapability {
    /// PVH entry point is present
    PvhEntryPresent(GuestAddress),
    /// PVH entry point is not present
    PvhEntryNotPresent,
    /// PVH entry point is ignored, even if available
    #[default]
    PvhEntryIgnored,
}

impl fmt::Display for PvhBootCapability {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        use self::PvhBootCapability::*;
        match self {
            PvhEntryPresent(pvh_entry_addr) => write!(
                f,
                "PVH entry point present at guest address: {:#x}",
                pvh_entry_addr.raw_value()
            ),
            PvhEntryNotPresent => write!(f, "PVH entry point not present"),
            PvhEntryIgnored => write!(f, "PVH entry point ignored"),
        }
    }
}

/// Physical relocation constraints of a PVH kernel.
///
/// A kernel advertises them with the `XEN_ELFNOTE_PHYS32_RELOC` ELF note, which tells the VMM
/// that the kernel can relocate itself when it is loaded at a guest physical address other than
/// the one it was linked at. Linux adds this note to `x86_64` kernels built with `CONFIG_PVH`,
/// since v6.12.
///
/// Use [`Elf::pvh_relocation`] to read the constraints of an image, pick an offset from
/// [`PvhRelocation::valid_offsets`] (randomly, to implement physical KASLR) and pass it as
/// `kernel_offset` to [`Elf::load`].
///
/// Only [`Elf::pvh_relocation`] creates values of this type, so [`align`](Self::align) is always
/// a nonzero power of two and [`image_end`](Self::image_end) is always greater than
/// [`image_start`](Self::image_start). Offsets are added to the link address, so only load
/// addresses at or above `image_start` are considered, even if [`min_addr`](Self::min_addr) is
/// lower.
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PvhRelocation {
    align: u64,
    min_addr: u64,
    max_addr: u64,
    image_start: u64,
    image_end: u64,
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
impl PvhRelocation {
    /// Required alignment of the guest physical address at which the image starts. Always a
    /// nonzero power of two.
    pub fn align(&self) -> u64 {
        self.align
    }

    /// Lowest guest physical address at which the image may start.
    pub fn min_addr(&self) -> u64 {
        self.min_addr
    }

    /// Highest guest physical address that the last byte of the image may occupy.
    pub fn max_addr(&self) -> u64 {
        self.max_addr
    }

    /// Guest physical address at which the image starts when loaded without an offset: the
    /// lowest `p_paddr` of its loadable segments.
    pub fn image_start(&self) -> u64 {
        self.image_start
    }

    /// Guest physical address right after the end of the image when loaded without an offset:
    /// the highest `p_paddr + p_memsz` of its loadable segments.
    pub fn image_end(&self) -> u64 {
        self.image_end
    }

    /// Returns whether loading the image with `kernel_offset` set to `offset` satisfies the
    /// relocation constraints.
    pub fn is_valid_offset(&self, offset: u64) -> bool {
        let (Some(start), Some(last)) = (
            self.image_start.checked_add(offset),
            (self.image_end - 1).checked_add(offset),
        ) else {
            return false;
        };
        start % self.align == 0 && start >= self.min_addr && last <= self.max_addr
    }

    /// Returns all offsets for which [`is_valid_offset`] holds, in increasing order.
    ///
    /// [`is_valid_offset`]: PvhRelocation::is_valid_offset
    pub fn valid_offsets(&self) -> impl Iterator<Item = u64> + Clone {
        let align = self.align;
        let image_size = self.image_end - self.image_start;
        let first_start = align_up(std::cmp::max(self.image_start, self.min_addr), align).ok();
        let last_start = self
            .max_addr
            .checked_add(1)
            .and_then(|end| end.checked_sub(image_size))
            .map(|start| start & !(align - 1));

        let (first_offset, count) = match (first_start, last_start) {
            (Some(first), Some(last)) if first <= last => {
                (first - self.image_start, (last - first) / align + 1)
            }
            _ => (0, 0),
        };
        (0..count).map(move |i| first_offset + i * align)
    }
}

/// Raw ELF (a.k.a. vmlinux) kernel image support.
pub struct Elf;

impl Elf {
    /// Verifies that magic numbers are present in the Elf header.
    fn validate_header(ehdr: &elf::Elf64_Ehdr) -> std::result::Result<(), Error> {
        // Sanity checks
        if ehdr.e_ident[elf::EI_MAG0] != elf::ELFMAG0
            || ehdr.e_ident[elf::EI_MAG1] != elf::ELFMAG1
            || ehdr.e_ident[elf::EI_MAG2] != elf::ELFMAG2
            || ehdr.e_ident[elf::EI_MAG3] != elf::ELFMAG3
        {
            return Err(Error::InvalidElfMagicNumber);
        }
        #[cfg(target_endian = "little")]
        if ehdr.e_ident[elf::EI_DATA] != elf::ELFDATA2LSB {
            return Err(Error::BigEndianElfOnLittle);
        }
        #[cfg(target_endian = "big")]
        if ehdr.e_ident[elf::EI_DATA] != elf::ELFDATA2MSB {
            return Err(Error::LittleEndianElfOnBig);
        }
        if ehdr.e_phentsize as usize != mem::size_of::<elf::Elf64_Phdr>() {
            return Err(Error::InvalidProgramHeaderSize);
        }
        if (ehdr.e_phoff as usize) < mem::size_of::<elf::Elf64_Ehdr>() {
            return Err(Error::InvalidProgramHeaderOffset);
        }
        Ok(())
    }

    /// Reads and validates the ELF header, then reads the program headers.
    fn read_headers<F>(kernel_image: &mut F) -> Result<(elf::Elf64_Ehdr, Vec<elf::Elf64_Phdr>)>
    where
        F: Read + Seek,
    {
        kernel_image.rewind().map_err(|_| Error::SeekElfStart)?;

        let mut ehdr = elf::Elf64_Ehdr::default();
        kernel_image
            .read_exact(ehdr.as_mut_slice())
            .map_err(|_| Error::ReadElfHeader)?;

        // Sanity checks.
        Self::validate_header(&ehdr)?;

        kernel_image
            .seek(SeekFrom::Start(ehdr.e_phoff))
            .map_err(|_| Error::SeekProgramHeader)?;

        let mut phdrs: Vec<elf::Elf64_Phdr> = vec![];
        for _ in 0usize..ehdr.e_phnum as usize {
            let mut phdr = elf::Elf64_Phdr::default();
            kernel_image
                .read_exact(phdr.as_mut_slice())
                .map_err(|_| Error::ReadProgramHeader)?;
            phdrs.push(phdr);
        }

        Ok((ehdr, phdrs))
    }

    /// Reads the PVH notes from the `PT_NOTE` segments of the image. If there is more than one
    /// such segment, the last one wins. Returns `None` if the image has no `PT_NOTE` segment.
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    fn read_pvh_notes<F>(
        phdrs: &[elf::Elf64_Phdr],
        kernel_image: &mut F,
    ) -> Result<Option<PvhNotes>>
    where
        F: Read + Seek,
    {
        let mut notes = None;
        for phdr in phdrs.iter().filter(|phdr| phdr.p_type == elf::PT_NOTE) {
            notes = Some(parse_elf_note(phdr, kernel_image)?);
        }
        Ok(notes)
    }

    /// Reads the physical relocation constraints of a PVH kernel image.
    ///
    /// Returns `None` if the image does not have a PVH entry point or does not advertise
    /// support for relocation through the `XEN_ELFNOTE_PHYS32_RELOC` ELF note. See
    /// [`PvhRelocation`] for how to use the result.
    ///
    /// # Arguments
    ///
    /// * `kernel_image` - Input vmlinux image.
    ///
    /// # Examples
    ///
    /// ```rust
    /// # use std::io::Cursor;
    /// # use linux_loader::loader::elf::Elf;
    /// let kernel_image = include_bytes!("test_elfnote.bin");
    /// // This image has a PVH entry point, but cannot be relocated.
    /// assert_eq!(
    ///     Elf::pvh_relocation(&mut Cursor::new(kernel_image)).unwrap(),
    ///     None
    /// );
    /// ```
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    pub fn pvh_relocation<F>(kernel_image: &mut F) -> Result<Option<PvhRelocation>>
    where
        F: Read + Seek,
    {
        let (_, phdrs) = Self::read_headers(kernel_image)?;
        match Self::read_pvh_notes(&phdrs, kernel_image)? {
            Some(notes) if notes.entry.is_some() => notes.relocation(&phdrs),
            _ => Ok(None),
        }
    }
}

impl KernelLoader for Elf {
    /// Loads a kernel from a vmlinux elf image into guest memory.
    ///
    /// By default, the kernel is loaded into guest memory at offset `phdr.p_paddr` specified
    /// by the elf image. When used, `kernel_offset` specifies a fixed offset from `phdr.p_paddr`
    /// at which to load the kernel. If `kernel_offset` is requested, the `pvh_boot_cap` field
    /// of the result is [`PvhBootCapability::PvhEntryIgnored`], unless the image advertises
    /// `PvhRelocation` constraints that `kernel_offset` satisfies. In that case, it holds the
    /// PVH entry point moved by `kernel_offset`.
    ///
    /// # Arguments
    ///
    /// * `guest_mem`: [`GuestMemoryBackend`] to load the kernel in.
    /// * `kernel_offset`: Offset to be added to default kernel load address in guest memory.
    /// * `kernel_image` - Input vmlinux image.
    /// * `highmem_start_address`: Address where high memory starts.
    ///
    /// # Examples
    ///
    /// ```rust
    /// # extern crate vm_memory;
    /// # use std::io::Cursor;
    /// # use linux_loader::loader::*;
    /// # use vm_memory::{Address, GuestAddress};
    /// # type GuestMemoryMmap = vm_memory::GuestMemoryMmap<()>;
    /// let mem_size: usize = 0x1000000;
    /// let himem_start = GuestAddress(0x0);
    /// let kernel_addr = GuestAddress(0x200000);
    /// let gm = GuestMemoryMmap::from_ranges(&[(GuestAddress(0x0), mem_size)]).unwrap();
    /// let mut kernel_image = vec![];
    /// kernel_image.extend_from_slice(include_bytes!("test_x86-64_elf.bin"));
    /// elf::Elf::load(
    ///     &gm,
    ///     Some(kernel_addr),
    ///     &mut Cursor::new(&kernel_image),
    ///     Some(himem_start),
    /// )
    /// .unwrap();
    /// ```
    ///
    /// [`GuestMemoryBackend`]: https://docs.rs/vm-memory/latest/vm_memory/guest_memory/trait.GuestMemoryBackend.html
    fn load<F, M: GuestMemoryBackend>(
        guest_mem: &M,
        kernel_offset: Option<GuestAddress>,
        kernel_image: &mut F,
        highmem_start_address: Option<GuestAddress>,
    ) -> Result<KernelLoaderResult>
    where
        F: Read + ReadVolatile + Seek,
    {
        let (ehdr, phdrs) = Self::read_headers(kernel_image)?;

        if let Some(addr) = highmem_start_address {
            if (ehdr.e_entry) < addr.raw_value() {
                return Err(Error::InvalidEntryAddress.into());
            }
        }

        let mut loader_result = KernelLoaderResult {
            kernel_load: match kernel_offset {
                Some(k_offset) => GuestAddress(
                    k_offset
                        .raw_value()
                        .checked_add(ehdr.e_entry)
                        .ok_or(Error::Overflow)?,
                ),
                None => GuestAddress(ehdr.e_entry),
            },
            ..Default::default()
        };

        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        {
            // With an offset, the PVH notes only matter if they describe a valid relocation. As before
            // they were parsed, a malformed note then just means that the PVH entry point is ignored.
            let notes = match kernel_offset {
                None => Self::read_pvh_notes(&phdrs, kernel_image)?,
                Some(_) => Self::read_pvh_notes(&phdrs, kernel_image).unwrap_or_default(),
            };
            if let Some(notes) = notes {
                loader_result.pvh_boot_cap = match (kernel_offset, notes.entry) {
                    (None, Some(entry)) => PvhBootCapability::PvhEntryPresent(entry),
                    (None, None) => PvhBootCapability::PvhEntryNotPresent,
                    // A PVH kernel is entered with paging disabled at the physical address of its
                    // entry point, so it has to be loaded at the address it was linked at unless it
                    // advertises that it can relocate itself. In that case, the entry point moves by
                    // the same offset as the rest of the image.
                    (Some(offset), Some(entry)) => match notes.relocation(&phdrs).ok().flatten() {
                        Some(reloc) if reloc.is_valid_offset(offset.raw_value()) => {
                            PvhBootCapability::PvhEntryPresent(
                                entry
                                    .checked_add(offset.raw_value())
                                    .ok_or(Error::Overflow)?,
                            )
                        }
                        _ => PvhBootCapability::PvhEntryIgnored,
                    },
                    (Some(_), None) => PvhBootCapability::PvhEntryIgnored,
                };
            }
        }

        // Read in each section pointed to by the program headers.
        for phdr in phdrs {
            if phdr.p_type != elf::PT_LOAD || phdr.p_filesz == 0 {
                continue;
            }

            kernel_image
                .seek(SeekFrom::Start(phdr.p_offset))
                .map_err(|_| Error::SeekKernelStart)?;

            // if the vmm does not specify where the kernel should be loaded, just
            // load it to the physical address p_paddr for each segment.
            let mem_offset = match kernel_offset {
                Some(k_offset) => k_offset
                    .checked_add(phdr.p_paddr)
                    .ok_or(Error::InvalidProgramHeaderAddress)?,
                None => GuestAddress(phdr.p_paddr),
            };

            guest_mem
                .read_exact_volatile_from(mem_offset, kernel_image, phdr.p_filesz as usize)
                .map_err(|_| Error::ReadKernelImage)?;

            let kernel_end = mem_offset
                .raw_value()
                .checked_add(phdr.p_memsz as GuestUsize)
                .ok_or(KernelLoaderError::MemoryOverflow)?;
            loader_result.kernel_end = std::cmp::max(loader_result.kernel_end, kernel_end);
        }

        // elf image has no setup_header which is defined for bzImage
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        {
            loader_result.setup_header = None;
        }

        Ok(loader_result)
    }
}

// Size of string "Xen", including the terminating NULL.
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
const PVH_NOTE_STR_SZ: usize = 4;

// Defaults for the values of `XEN_ELFNOTE_PHYS32_RELOC`, as documented in
// `xen/include/public/elfnote.h`.
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
const PVH_RELOC_DEFAULT_ALIGN: u64 = 0x20_0000;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
const PVH_RELOC_MIN_SEGMENT_ALIGN: u64 = 0x1000;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
const PVH_RELOC_DEFAULT_MAX_ADDR: u64 = 0xffff_ffff;

/// PVH related ELF notes found in a `PT_NOTE` segment.
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
#[derive(Debug, Default)]
struct PvhNotes {
    /// Entry point encoded by `XEN_ELFNOTE_PHYS32_ENTRY`.
    entry: Option<GuestAddress>,
    /// Values encoded by `XEN_ELFNOTE_PHYS32_RELOC`, if the note is present. The note holds
    /// up to three 32-bit values: the alignment, the minimum address and the maximum address.
    reloc: Option<[Option<u32>; 3]>,
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
impl PvhNotes {
    /// Builds the relocation constraints from `XEN_ELFNOTE_PHYS32_RELOC`, filling in the
    /// documented defaults for the values that the note leaves out. Returns `None` if the note
    /// is not present or if the image has nothing to load.
    fn relocation(&self, phdrs: &[elf::Elf64_Phdr]) -> Result<Option<PvhRelocation>> {
        let Some([align, min_addr, max_addr]) = self.reloc else {
            return Ok(None);
        };

        let mut extent: Option<(u64, u64)> = None;
        for phdr in phdrs
            .iter()
            .filter(|phdr| phdr.p_type == elf::PT_LOAD && phdr.p_memsz != 0)
        {
            let end = phdr
                .p_paddr
                .checked_add(phdr.p_memsz)
                .ok_or(Error::Overflow)?;
            extent = Some(match extent {
                None => (phdr.p_paddr, end),
                Some((start, prev_end)) => (
                    std::cmp::min(start, phdr.p_paddr),
                    std::cmp::max(prev_end, end),
                ),
            });
        }
        let Some((image_start, image_end)) = extent else {
            return Ok(None);
        };

        let align = match align {
            Some(align) if u64::from(align).is_power_of_two() => u64::from(align),
            Some(_) => return Err(Error::InvalidPvhNote.into()),
            // Without an alignment in the note, use the largest alignment of the loadable
            // segments, if it is at least 4 KiB.
            None => match phdrs
                .iter()
                .filter(|phdr| phdr.p_type == elf::PT_LOAD)
                .map(|phdr| phdr.p_align)
                .max()
            {
                Some(align) if align >= PVH_RELOC_MIN_SEGMENT_ALIGN => {
                    if !align.is_power_of_two() {
                        return Err(Error::Align.into());
                    }
                    align
                }
                _ => PVH_RELOC_DEFAULT_ALIGN,
            },
        };

        Ok(Some(PvhRelocation {
            align,
            min_addr: min_addr.map_or(0, u64::from),
            max_addr: max_addr.map_or(PVH_RELOC_DEFAULT_MAX_ADDR, u64::from),
            image_start,
            image_end,
        }))
    }
}

/// Examines a supplied elf program header of type `PT_NOTE` for the ELF notes of the PVH boot
/// protocol:
/// - `XEN_ELFNOTE_PHYS32_ENTRY` (0x12) encodes a physical 32-bit entry point address into the
///   kernel, which is used when launching guests in 32-bit (protected) mode with paging
///   disabled.
/// - `XEN_ELFNOTE_PHYS32_RELOC` (0x13) tells that the kernel can be loaded at a different
///   physical address than the one it was linked at, and encodes constraints on that address.
///
/// If a note is present more than once, the first one is used.
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
fn parse_elf_note<F>(phdr: &elf::Elf64_Phdr, kernel_image: &mut F) -> Result<PvhNotes>
where
    F: Read + Seek,
{
    // Type of note header that encodes a 32-bit entry point address to boot a guest kernel using
    // the PVH boot protocol.
    const XEN_ELFNOTE_PHYS32_ENTRY: u32 = 18;
    // Type of note header that encodes the physical relocation constraints of a PVH kernel.
    const XEN_ELFNOTE_PHYS32_RELOC: u32 = 19;

    // Alignment of ELF notes, starting address of name field and descriptor field have a 4-byte
    // alignment.
    //
    // See refer from:
    //  - 'Note Section' of 'Executable and Linking Format (ELF) Specification' v1.2.
    //  - Linux implementations, https://elixir.bootlin.com/linux/v6.1/source/include/linux/elfnote.h#L56
    const ELFNOTE_ALIGN: u64 = 4;

    let mut notes = PvhNotes::default();
    let mut nhdr: elf::Elf64_Nhdr = Default::default();
    let mut read_size: usize = 0;
    let nhdr_sz = mem::size_of::<elf::Elf64_Nhdr>();

    while read_size < phdr.p_filesz as usize {
        kernel_image
            // The conversion here does not truncate, since `read_size` is of `usize` type, which
            // can be at maximum 8 bytes long.
            .seek(SeekFrom::Start(phdr.p_offset + read_size as u64))
            .map_err(|_| Error::SeekNoteHeader)?;
        kernel_image
            .read_exact(nhdr.as_mut_slice())
            .map_err(|_| Error::ReadNoteHeader)?;

        // Check if the note header's name and type match the ones specified by the PVH ABI.
        if (nhdr.n_type == XEN_ELFNOTE_PHYS32_ENTRY || nhdr.n_type == XEN_ELFNOTE_PHYS32_RELOC)
            && nhdr.n_namesz as usize == PVH_NOTE_STR_SZ
        {
            let mut buf = [0u8; PVH_NOTE_STR_SZ];
            kernel_image
                .read_exact(&mut buf)
                .map_err(|_| Error::ReadNoteHeader)?;
            // The name field is already 4-byte aligned, so the descriptor field follows it.
            if buf == *b"Xen\0" {
                if nhdr.n_type == XEN_ELFNOTE_PHYS32_ENTRY && notes.entry.is_none() {
                    // The PVH entry point is a 32-bit address, so the descriptor field must be
                    // capable of storing all such addresses.
                    if (nhdr.n_descsz as usize) < mem::size_of::<u32>() {
                        return Err(Error::InvalidPvhNote.into());
                    }
                    // Read 32-bit address stored in the PVH note descriptor field.
                    notes.entry = Some(GuestAddress(read_u32(kernel_image)?.into()));
                } else if nhdr.n_type == XEN_ELFNOTE_PHYS32_RELOC && notes.reloc.is_none() {
                    // All values of this note are optional.
                    let mut values = [None; 3];
                    let count = nhdr.n_descsz as usize / mem::size_of::<u32>();
                    for value in values.iter_mut().take(count) {
                        *value = Some(read_u32(kernel_image)?);
                    }
                    notes.reloc = Some(values);
                }
            }
        }

        // Stop once both notes are found, so that anything malformed after them doesn't matter.
        if notes.entry.is_some() && notes.reloc.is_some() {
            break;
        }

        // Skip the note header plus the size of its fields (with alignment).
        let namesz_aligned = align_up(u64::from(nhdr.n_namesz), ELFNOTE_ALIGN)?;
        let descsz_aligned = align_up(u64::from(nhdr.n_descsz), ELFNOTE_ALIGN)?;

        // `namesz` and `descsz` are both `u32`s. We need to also verify for overflow, to be sure
        // we do not lose information.
        if namesz_aligned > u32::MAX.into() || descsz_aligned > u32::MAX.into() {
            return Err(Error::Overflow.into());
        }

        read_size = read_size
            .checked_add(nhdr_sz) // Skip the ELF_NOTE known sized fields.
            // Safe to truncate or change the type to `usize` (4 or 8 bytes depending on the
            // architecture 32/64 bits) since we validated that we do not lose information.
            .and_then(|read_size| read_size.checked_add(namesz_aligned as usize))
            .and_then(|read_size| read_size.checked_add(descsz_aligned as usize))
            .ok_or(Error::Overflow)?;
    }

    Ok(notes)
}

/// Reads a little-endian `u32` from a note descriptor field.
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
fn read_u32<F: Read>(kernel_image: &mut F) -> Result<u32> {
    let mut bytes = [0; mem::size_of::<u32>()];
    kernel_image
        .read_exact(&mut bytes)
        .map_err(|_| Error::ReadNoteHeader)?;
    Ok(u32::from_le_bytes(bytes))
}

/// Align address upwards. Adapted from x86_64 crate:
/// https://docs.rs/x86_64/latest/x86_64/addr/fn.align_up.html
///
/// Returns the smallest x with alignment `align` so that x >= addr if the alignment is a power of
/// 2, or an error otherwise.
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
fn align_up(addr: u64, align: u64) -> result::Result<u64, Error> {
    if !align.is_power_of_two() {
        return Err(Error::Align);
    }
    let align_mask = align - 1;
    if addr & align_mask == 0 {
        Ok(addr) // already aligned
    } else {
        // Safe to unchecked add because this can be at maximum `2^64` - 1, which is not
        // overflowing.
        Ok((addr | align_mask) + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use vm_memory::{Address, GuestAddress};
    type GuestMemoryMmap = vm_memory::GuestMemoryMmap<()>;

    const MEM_SIZE: u64 = 0x100_0000;

    fn create_guest_mem() -> GuestMemoryMmap {
        GuestMemoryMmap::from_ranges(&[(GuestAddress(0x0), (MEM_SIZE as usize))]).unwrap()
    }

    fn make_x86_64_elf_bin() -> Vec<u8> {
        include_bytes!("test_x86-64_elf.bin").to_vec()
    }

    fn make_aarch64_elf_bin() -> Vec<u8> {
        include_bytes!("test_arm64_elf.bin").to_vec()
    }

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    fn make_elfnote() -> Vec<u8> {
        include_bytes!("test_elfnote.bin").to_vec()
    }

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    fn make_elfnote_8byte_align() -> Vec<u8> {
        include_bytes!("test_elfnote_8byte_align.bin").to_vec()
    }

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    fn make_dummy_elfnote() -> Vec<u8> {
        include_bytes!("test_dummy_note.bin").to_vec()
    }

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    fn make_invalid_pvh_note() -> Vec<u8> {
        include_bytes!("test_invalid_pvh_note.bin").to_vec()
    }

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    fn make_elfnote_bad_align() -> Vec<u8> {
        include_bytes!("test_bad_align.bin").to_vec()
    }

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    fn make_pvh_reloc() -> Vec<u8> {
        include_bytes!("test_pvh_reloc.bin").to_vec()
    }

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    fn make_pvh_reloc_align_only() -> Vec<u8> {
        include_bytes!("test_pvh_reloc_align_only.bin").to_vec()
    }

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    fn make_pvh_reloc_empty() -> Vec<u8> {
        include_bytes!("test_pvh_reloc_empty.bin").to_vec()
    }

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    fn make_pvh_reloc_bad_align() -> Vec<u8> {
        include_bytes!("test_pvh_reloc_bad_align.bin").to_vec()
    }

    #[test]
    fn test_load_x86_64_elf() {
        let gm = create_guest_mem();
        let image = make_x86_64_elf_bin();
        let kernel_addr = GuestAddress(0x200000);
        let mut highmem_start_address = GuestAddress(0x0);
        let mut loader_result = Elf::load(
            &gm,
            Some(kernel_addr),
            &mut Cursor::new(&image),
            Some(highmem_start_address),
        )
        .unwrap();
        assert_eq!(loader_result.kernel_load.raw_value(), 0x200400);

        loader_result = Elf::load(&gm, Some(kernel_addr), &mut Cursor::new(&image), None).unwrap();
        assert_eq!(loader_result.kernel_load.raw_value(), 0x200400);

        loader_result = Elf::load(
            &gm,
            None,
            &mut Cursor::new(&image),
            Some(highmem_start_address),
        )
        .unwrap();
        assert_eq!(loader_result.kernel_load.raw_value(), 0x400);

        highmem_start_address = GuestAddress(0xa00000);
        assert_eq!(
            Some(KernelLoaderError::Elf(Error::InvalidEntryAddress)),
            Elf::load(
                &gm,
                None,
                &mut Cursor::new(&image),
                Some(highmem_start_address)
            )
            .err()
        );
    }

    #[test]
    fn test_load_aarch64_elf() {
        let gm = create_guest_mem();
        let image = make_aarch64_elf_bin();

        assert_eq!(
            Elf::load(&gm, None, &mut Cursor::new(&image), None)
                .unwrap()
                .kernel_load
                .raw_value(),
            0x4000b0
        );
    }

    #[test]
    fn test_bad_magic_number() {
        let gm = create_guest_mem();
        let kernel_addr = GuestAddress(0x0);
        let mut bad_image = make_x86_64_elf_bin();
        bad_image[0x1] = 0x33;
        assert_eq!(
            Some(KernelLoaderError::Elf(Error::InvalidElfMagicNumber)),
            Elf::load(&gm, Some(kernel_addr), &mut Cursor::new(&bad_image), None).err()
        );
    }

    #[test]
    fn test_bad_endian() {
        // Only native endian is supported.
        let gm = create_guest_mem();
        let kernel_addr = GuestAddress(0x0);
        let mut bad_image = make_x86_64_elf_bin();

        #[cfg(target_endian = "little")]
        {
            bad_image[0x5] = elf::ELFDATA2MSB;
            assert_eq!(
                Some(KernelLoaderError::Elf(Error::BigEndianElfOnLittle)),
                Elf::load(&gm, Some(kernel_addr), &mut Cursor::new(&bad_image), None).err()
            );
        }
        #[cfg(target_endian = "big")]
        {
            bad_image[0x5] = elf::ELFDATA2LSB;
            assert_eq!(
                Some(KernelLoaderError::Elf(Error::LittleEndianElfOnBig)),
                Elf::load(&gm, Some(kernel_addr), &mut Cursor::new(&bad_image), None).err()
            );
        }
    }

    #[test]
    fn test_bad_phoff() {
        // Program header has to be past the end of the elf header.
        let gm = create_guest_mem();
        let kernel_addr = GuestAddress(0x0);
        let mut bad_image = make_x86_64_elf_bin();
        bad_image[0x20] = 0x10;
        assert_eq!(
            Some(KernelLoaderError::Elf(Error::InvalidProgramHeaderOffset)),
            Elf::load(&gm, Some(kernel_addr), &mut Cursor::new(&bad_image), None).err()
        );
    }

    #[test]
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    fn test_load_pvh() {
        let gm = create_guest_mem();
        let pvhnote_image = make_elfnote();
        let loader_result = Elf::load(&gm, None, &mut Cursor::new(&pvhnote_image), None).unwrap();
        assert_eq!(
            loader_result.pvh_boot_cap,
            PvhBootCapability::PvhEntryPresent(GuestAddress(0x1e1fe1f))
        );

        // Verify that PVH is ignored when kernel_start is requested
        let loader_result = Elf::load(
            &gm,
            Some(GuestAddress(0x0020_0000)),
            &mut Cursor::new(&pvhnote_image),
            None,
        )
        .unwrap();
        assert_eq!(
            loader_result.pvh_boot_cap,
            PvhBootCapability::PvhEntryIgnored
        );
    }

    #[test]
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    fn test_dummy_elfnote() {
        let gm = create_guest_mem();
        let dummynote_image = make_dummy_elfnote();
        let loader_result = Elf::load(&gm, None, &mut Cursor::new(&dummynote_image), None).unwrap();
        assert_eq!(
            loader_result.pvh_boot_cap,
            PvhBootCapability::PvhEntryNotPresent
        );
    }

    #[test]
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    fn test_bad_elfnote() {
        let gm = create_guest_mem();
        let badnote_image = make_invalid_pvh_note();
        assert_eq!(
            Some(KernelLoaderError::Elf(Error::InvalidPvhNote)),
            Elf::load(&gm, None, &mut Cursor::new(&badnote_image), None).err()
        );
    }

    #[test]
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    fn test_load_pvh_with_align() {
        // Alignment of ELF notes is always const value (4-bytes), ELF notes parse should not get Align
        // error.
        {
            let gm =
                GuestMemoryMmap::from_ranges(&[(GuestAddress(0x0), (0x1000_0000_usize))]).unwrap();
            let bad_align_image = make_elfnote_bad_align();
            assert_ne!(
                Some(KernelLoaderError::Elf(Error::Align)),
                Elf::load(&gm, None, &mut Cursor::new(&bad_align_image), None).err()
            );
        }

        // Alignment of ELF notes is always const value (4-byte), ELF notes parse should always
        // success even there is incorrect p_align in phdr.
        {
            let gm = create_guest_mem();
            let pvhnote_image = make_elfnote_8byte_align();
            let loader_result =
                Elf::load(&gm, None, &mut Cursor::new(&pvhnote_image), None).unwrap();
            assert_eq!(
                loader_result.pvh_boot_cap,
                PvhBootCapability::PvhEntryPresent(GuestAddress(0x1e1fe1f))
            );
        }
    }

    #[test]
    fn test_overflow_loadaddr() {
        let gm = create_guest_mem();
        let image = make_x86_64_elf_bin();
        assert_eq!(
            Some(KernelLoaderError::Elf(Error::Overflow)),
            Elf::load(
                &gm,
                Some(GuestAddress(u64::MAX)),
                &mut Cursor::new(&image),
                None
            )
            .err()
        );
    }

    #[test]
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    fn test_pvh_relocation() {
        // Alignment, minimum and maximum addresses all come from the note.
        let reloc = Elf::pvh_relocation(&mut Cursor::new(&make_pvh_reloc()))
            .unwrap()
            .unwrap();
        assert_eq!(
            reloc,
            PvhRelocation {
                align: 0x20_0000,
                min_addr: 0x20_0000,
                max_addr: 0xff_ffff,
                image_start: 0x20_0000,
                image_end: 0x20_0100,
            }
        );
        assert_eq!(reloc.align(), 0x20_0000);
        assert_eq!(reloc.min_addr(), 0x20_0000);
        assert_eq!(reloc.max_addr(), 0xff_ffff);
        assert_eq!(reloc.image_start(), 0x20_0000);
        assert_eq!(reloc.image_end(), 0x20_0100);
        let offsets: Vec<u64> = reloc.valid_offsets().collect();
        assert_eq!(offsets, (0..=6).map(|i| i * 0x20_0000).collect::<Vec<_>>());
        assert!(offsets.iter().all(|&offset| reloc.is_valid_offset(offset)));
        // Not aligned.
        assert!(!reloc.is_valid_offset(0x10_0000));
        // The last byte of the image would be past the maximum address.
        assert!(!reloc.is_valid_offset(0xe0_0000));
        // Overflow.
        assert!(!reloc.is_valid_offset(u64::MAX));

        // Only the alignment comes from the note. The image is not aligned to it at its link
        // address, so offset 0 is not valid.
        let reloc = Elf::pvh_relocation(&mut Cursor::new(&make_pvh_reloc_align_only()))
            .unwrap()
            .unwrap();
        assert_eq!(reloc.align(), 0x40_0000);
        assert_eq!(reloc.min_addr(), 0);
        assert_eq!(reloc.max_addr(), 0xffff_ffff);
        assert!(!reloc.is_valid_offset(0));
        assert_eq!(reloc.valid_offsets().next(), Some(0x20_0000));
        assert_eq!(reloc.valid_offsets().last(), Some(0xffa0_0000));

        // Empty note: the alignment comes from the loadable segment.
        let reloc = Elf::pvh_relocation(&mut Cursor::new(&make_pvh_reloc_empty()))
            .unwrap()
            .unwrap();
        assert_eq!(reloc.align(), 0x1000);
        assert_eq!(reloc.min_addr(), 0);
        assert_eq!(reloc.max_addr(), 0xffff_ffff);
        assert_eq!(reloc.valid_offsets().next(), Some(0));
        assert_eq!(reloc.valid_offsets().last(), Some(0xffdf_f000));

        // The alignment is not a power of two.
        assert_eq!(
            Some(KernelLoaderError::Elf(Error::InvalidPvhNote)),
            Elf::pvh_relocation(&mut Cursor::new(&make_pvh_reloc_bad_align())).err()
        );

        // PVH entry point but no relocation note.
        assert_eq!(
            Elf::pvh_relocation(&mut Cursor::new(&make_elfnote())).unwrap(),
            None
        );
        // No notes at all.
        assert_eq!(
            Elf::pvh_relocation(&mut Cursor::new(&make_x86_64_elf_bin())).unwrap(),
            None
        );
        // Not an ELF image.
        let mut bad_image = make_pvh_reloc();
        bad_image[0x1] = 0x33;
        assert_eq!(
            Some(KernelLoaderError::Elf(Error::InvalidElfMagicNumber)),
            Elf::pvh_relocation(&mut Cursor::new(&bad_image)).err()
        );
    }

    #[test]
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    fn test_pvh_relocation_valid_offsets_empty() {
        // The image does not fit below the maximum address.
        let reloc = PvhRelocation {
            align: 0x1000,
            min_addr: 0,
            max_addr: 0xfff,
            image_start: 0,
            image_end: 0x2000,
        };
        assert_eq!(reloc.valid_offsets().next(), None);
        assert!(!reloc.is_valid_offset(0));

        // The minimum address is past the maximum address.
        let reloc = PvhRelocation {
            align: 0x1000,
            min_addr: 0x10_0000,
            max_addr: 0xf_ffff,
            image_start: 0,
            image_end: 0x1000,
        };
        assert_eq!(reloc.valid_offsets().next(), None);
    }

    #[test]
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    fn test_load_pvh_relocated() {
        let gm = create_guest_mem();
        let image = make_pvh_reloc();

        // Without an offset, the image is loaded at its link address.
        let loader_result = Elf::load(&gm, None, &mut Cursor::new(&image), None).unwrap();
        assert_eq!(
            loader_result.pvh_boot_cap,
            PvhBootCapability::PvhEntryPresent(GuestAddress(0x20_0000))
        );

        // A valid offset moves the PVH entry point with the image.
        let loader_result = Elf::load(
            &gm,
            Some(GuestAddress(0x40_0000)),
            &mut Cursor::new(&image),
            None,
        )
        .unwrap();
        assert_eq!(
            loader_result.pvh_boot_cap,
            PvhBootCapability::PvhEntryPresent(GuestAddress(0x60_0000))
        );
        assert_eq!(loader_result.kernel_load, GuestAddress(0x60_0000));
        assert_eq!(loader_result.kernel_end, 0x60_0100);
        assert_eq!(gm.read_obj::<u8>(GuestAddress(0x60_0000)).unwrap(), 0xf4);

        // A misaligned offset is not valid, so PVH is ignored.
        let loader_result = Elf::load(
            &gm,
            Some(GuestAddress(0x10_0000)),
            &mut Cursor::new(&image),
            None,
        )
        .unwrap();
        assert_eq!(
            loader_result.pvh_boot_cap,
            PvhBootCapability::PvhEntryIgnored
        );

        // An offset that moves the image past its maximum address is not valid either.
        let gm = GuestMemoryMmap::from_ranges(&[(GuestAddress(0x0), 0x200_0000)]).unwrap();
        let loader_result = Elf::load(
            &gm,
            Some(GuestAddress(0xe0_0000)),
            &mut Cursor::new(&image),
            None,
        )
        .unwrap();
        assert_eq!(
            loader_result.pvh_boot_cap,
            PvhBootCapability::PvhEntryIgnored
        );
    }

    #[test]
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    fn test_load_pvh_bad_reloc_note() {
        let gm = create_guest_mem();
        let image = make_pvh_reloc_bad_align();

        // The relocation note is only needed when an offset is requested.
        let loader_result = Elf::load(&gm, None, &mut Cursor::new(&image), None).unwrap();
        assert_eq!(
            loader_result.pvh_boot_cap,
            PvhBootCapability::PvhEntryPresent(GuestAddress(0x20_0000))
        );

        // With an offset, an invalid relocation note means that PVH is ignored, as for kernels
        // without the note.
        let loader_result = Elf::load(
            &gm,
            Some(GuestAddress(0x20_0000)),
            &mut Cursor::new(&image),
            None,
        )
        .unwrap();
        assert_eq!(
            loader_result.pvh_boot_cap,
            PvhBootCapability::PvhEntryIgnored
        );
    }

    #[test]
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    fn test_pvh_relocation_without_entry() {
        // Change the type of the XEN_ELFNOTE_PHYS32_ENTRY note, which comes first in the note
        // segment at 0x1100, so that only XEN_ELFNOTE_PHYS32_RELOC is left.
        let mut image = make_pvh_reloc();
        assert_eq!(image[0x1108], 0x12);
        image[0x1108] = 0x01;
        assert_eq!(Elf::pvh_relocation(&mut Cursor::new(&image)).unwrap(), None);

        let gm = create_guest_mem();
        let loader_result = Elf::load(
            &gm,
            Some(GuestAddress(0x20_0000)),
            &mut Cursor::new(&image),
            None,
        )
        .unwrap();
        assert_eq!(
            loader_result.pvh_boot_cap,
            PvhBootCapability::PvhEntryIgnored
        );
    }
}
