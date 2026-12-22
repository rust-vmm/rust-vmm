// Copyright 2020 Amazon.com, Inc. or its affiliates. All Rights Reserved.
//
// Copyright © 2019 Intel Corporation
//
// SPDX-License-Identifier: Apache-2.0 OR BSD-3-Clause

//! Virtio block request parsing abstraction.
//!
//! This module provides the following abstraction for parsing a virtio block device request:
//!
//! - [`Request`](struct.Request.html) which handles the parsing of the block device request via
//! [`Request::parse`](struct.Request.html#method.parse) method. The method makes no assumption
//! about how the driver splits a request into descriptors (VIRTIO 1.3, 2.7.4.1). It takes the
//! descriptor chain as two sequences of bytes:
//!     - the device-readable bytes: the request header, then the data to write.
//!     - the device-writable bytes: the buffer for the data to read, then the request status, which
//!       is the last byte.
//! Any element can span several descriptors, and a descriptor can hold several elements. The only
//! requirement is: The driver MUST place any device-writable descriptor elements after any
//! device-readable descriptor elements (VIRTIO 1.3, 2.7.4.2).

use std::fmt::{self, Display};
use std::mem::size_of;
use std::ops::Deref;
use std::result;

use virtio_bindings::bindings::virtio_blk::{
    VIRTIO_BLK_T_DISCARD, VIRTIO_BLK_T_FLUSH, VIRTIO_BLK_T_GET_ID, VIRTIO_BLK_T_IN,
    VIRTIO_BLK_T_OUT, VIRTIO_BLK_T_WRITE_ZEROES,
};

use virtio_queue::{
    desc::{split::Descriptor as SplitDescriptor, RawDescriptor},
    DescriptorChain,
};
use vm_memory::{
    Address, ByteValued, Bytes, GuestAddress, GuestMemory, GuestMemoryError, Permissions,
};

/// Block request parsing errors.
#[derive(Debug)]
pub enum Error {
    /// Too few descriptors in a descriptor chain.
    DescriptorChainTooShort,
    /// Descriptor that was too short to use.
    DescriptorLengthTooSmall,
    /// Invalid memory access.
    GuestMemory(GuestMemoryError),
    /// Invalid sector value for a flush request.
    InvalidFlushSector,
    /// Read only descriptor that protocol says to write to.
    UnexpectedReadOnlyDescriptor,
    /// Write only descriptor that protocol says to read from.
    UnexpectedWriteOnlyDescriptor,
}

impl Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        use self::Error::*;

        match self {
            DescriptorChainTooShort => write!(f, "descriptor chain too short"),
            DescriptorLengthTooSmall => write!(f, "descriptor length too small"),
            GuestMemory(ref err) => write!(f, "error accessing guest memory: {err}"),
            InvalidFlushSector => write!(f, "invalid sector in flush request, it should be 0"),
            UnexpectedReadOnlyDescriptor => write!(f, "unexpected read only descriptor"),
            UnexpectedWriteOnlyDescriptor => write!(f, "unexpected write only descriptor"),
        }
    }
}

/// Dedicated [`Result`](https://doc.rust-lang.org/std/result/) type.
pub type Result<T> = result::Result<T, Error>;

/// Type of request from driver to device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestType {
    /// Read request.
    In,
    /// Write request.
    Out,
    /// Flush request.
    Flush,
    /// Get device ID request.
    GetDeviceID,
    /// Discard request.
    Discard,
    /// Write zeroes request.
    WriteZeroes,
    /// Unknown request.
    Unsupported(u32),
}

impl From<u32> for RequestType {
    fn from(value: u32) -> Self {
        match value {
            VIRTIO_BLK_T_IN => RequestType::In,
            VIRTIO_BLK_T_OUT => RequestType::Out,
            VIRTIO_BLK_T_FLUSH => RequestType::Flush,
            VIRTIO_BLK_T_GET_ID => RequestType::GetDeviceID,
            VIRTIO_BLK_T_DISCARD => RequestType::Discard,
            VIRTIO_BLK_T_WRITE_ZEROES => RequestType::WriteZeroes,
            t => RequestType::Unsupported(t),
        }
    }
}

/// Block request header.
#[derive(Copy, Clone, Debug, Default)]
#[repr(C)]
struct RequestHeader {
    request_type: u32,
    _reserved: u32,
    sector: u64,
}

/// Stores the necessary information for further execution of a block request.
#[derive(Debug, PartialEq, Eq)]
pub struct Request {
    /// The type of the request.
    request_type: RequestType,
    /// Stores the (address, data length) pairs of the request data: what the
    /// descriptors hold besides the header and the status.
    data: Vec<(GuestAddress, u32)>,
    /// The offset (multiplied by 512) where the read or write is to occur.
    sector: u64,
    /// The address where the device should write the request status.
    status_addr: GuestAddress,
}

// SAFETY: Safe because RequestHeader contains only plain data.
unsafe impl ByteValued for RequestHeader {}

impl Request {
    /// Returns the request type.
    pub fn request_type(&self) -> RequestType {
        self.request_type
    }

    /// Returns the (address, len) pairs where the request data is in the guest memory.
    pub fn data(&self) -> &[(GuestAddress, u32)] {
        &self.data
    }

    /// Returns the sector.
    pub fn sector(&self) -> u64 {
        self.sector
    }

    /// Returns the status address.
    pub fn status_addr(&self) -> GuestAddress {
        self.status_addr
    }

    /// Returns the total length of request data.
    pub fn total_data_len(&self) -> u64 {
        // The maximum queue size is 32768 (2^15), which is the maximum  possible descriptor chain
        // length and since data length is an u32, this sum can not overflow an u64.
        self.data.iter().map(|x| x.1 as u64).sum()
    }

    // Returns the address of the status, the last byte of the last descriptor of the chain.
    fn status_addr_in<M>(mem: &M, desc: RawDescriptor) -> Result<GuestAddress>
    where
        M: GuestMemory + ?Sized,
    {
        let desc = SplitDescriptor::from(desc);
        // The status MUST always be writable.
        if !desc.is_write_only() {
            return Err(Error::UnexpectedReadOnlyDescriptor);
        }
        let offset = desc
            .len()
            .checked_sub(1)
            .ok_or(Error::DescriptorLengthTooSmall)?;
        let addr = checked_add(desc.addr(), offset)?;

        // Check that the address of the status is valid in guest memory.
        // We will write an u8 status here after executing the request.
        if !mem.check_range(addr, size_of::<u8>(), Permissions::Write) {
            return Err(Error::GuestMemory(GuestMemoryError::InvalidGuestAddress(
                addr,
            )));
        }

        Ok(addr)
    }

    /// Parses a `desc_chain` and returns the associated `Request`.
    ///
    /// The checks we're doing here are mostly the `MUST`s from the virtio specification, among
    /// them `The driver MUST place any device-writable descriptor elements after any
    /// device-readable descriptor elements`. The way in which the request is split into
    /// descriptors does not matter.
    ///
    /// # Arguments
    ///
    /// * `desc_chain` - A mutable reference to the descriptor chain that should point to the buffers of a virtio block request.
    pub fn parse<M>(desc_chain: &mut DescriptorChain<M>) -> Result<Request>
    where
        M: Deref,
        M::Target: GuestMemory,
    {
        let mut desc = desc_chain.next().ok_or(Error::DescriptorChainTooShort)?;

        // The header is the first device-readable bytes.
        let mut request_header = RequestHeader::default();
        let mut header_left = request_header.as_mut_slice();
        let header_end = loop {
            // The header contains the request type which MUST be readable.
            if desc.is_write_only() {
                return Err(Error::UnexpectedWriteOnlyDescriptor);
            }
            // The header is 16 bytes long, so the conversions are lossless.
            let len = header_left.len().min(desc.len() as usize);
            let (part, left) = header_left.split_at_mut(len);
            desc_chain
                .memory()
                .read_slice(part, desc.addr())
                .map_err(Error::GuestMemory)?;
            if left.is_empty() {
                break len as u32;
            }
            header_left = left;
            desc = desc_chain.next().ok_or(Error::DescriptorChainTooShort)?;
        };

        if request_header.request_type == VIRTIO_BLK_T_FLUSH && request_header.sector != 0 {
            return Err(Error::InvalidFlushSector);
        }

        let request_type = RequestType::from(request_header.request_type);

        // The rest is the data, except for the last byte.
        let mut data = Vec::new();
        // A request whose data the device writes has no device-readable data. What follows the
        // header in its descriptor is ignored then.
        let device_writes_data = matches!(request_type, RequestType::In | RequestType::GetDeviceID);
        if desc.len() > header_end && !device_writes_data {
            data.push((
                checked_add(desc.addr(), header_end)?,
                desc.len() - header_end,
            ));
        }

        if !desc.has_next() {
            return Err(Error::DescriptorChainTooShort);
        }
        let mut writable = false;
        let mut readable_data = false;
        while desc.has_next() {
            desc = desc_chain.next().ok_or(Error::DescriptorChainTooShort)?;
            if desc.is_write_only() {
                writable = true;
            } else if writable {
                return Err(Error::UnexpectedReadOnlyDescriptor);
            } else if desc.len() > 0 {
                readable_data = true;
            }
            if desc.len() > 0 {
                data.push((desc.addr(), desc.len()));
            }
        }

        let status_addr = Request::status_addr_in(desc_chain.memory(), RawDescriptor::from(desc))?;
        // The last descriptor is not empty, so it is the last one in `data`.
        match data.last_mut() {
            Some((_, len)) if *len > 1 => *len -= 1,
            _ => {
                data.pop();
            }
        }

        // We do this check only for the device-readable buffers, as opposed to
        // also check that the device doesn't want to read a device-writable buffer
        // because this one is not a MUST (the device MAY do that for debugging or
        // diagnostic purposes).
        if readable_data && request_type == RequestType::In {
            return Err(Error::UnexpectedReadOnlyDescriptor);
        }

        Ok(Request {
            request_type,
            data,
            sector: request_header.sector,
            status_addr,
        })
    }
}

// Adds an offset inside of a descriptor to the address of the descriptor.
fn checked_add(addr: GuestAddress, offset: u32) -> Result<GuestAddress> {
    addr.checked_add(u64::from(offset))
        .ok_or(Error::GuestMemory(GuestMemoryError::InvalidGuestAddress(
            addr,
        )))
}

#[cfg(test)]
mod tests {
    use super::*;

    use vm_memory::GuestMemoryMmap;

    use virtio_bindings::bindings::virtio_ring::VRING_DESC_F_WRITE;
    use virtio_queue::mock::MockSplitQueue;

    impl PartialEq for Error {
        fn eq(&self, other: &Self) -> bool {
            use self::Error::*;
            match (self, other) {
                (DescriptorChainTooShort, DescriptorChainTooShort) => true,
                (DescriptorLengthTooSmall, DescriptorLengthTooSmall) => true,
                (GuestMemory(ref e), GuestMemory(ref other_e)) => {
                    format!("{e}").eq(&format!("{other_e}"))
                }
                (InvalidFlushSector, InvalidFlushSector) => true,
                (UnexpectedReadOnlyDescriptor, UnexpectedReadOnlyDescriptor) => true,
                (UnexpectedWriteOnlyDescriptor, UnexpectedWriteOnlyDescriptor) => true,
                _ => false,
            }
        }
    }

    impl Request {
        /// Manually create mock `Request` instances.
        pub fn new(
            request_type: RequestType,
            data: Vec<(GuestAddress, u32)>,
            sector: u64,
            status_addr: GuestAddress,
        ) -> Self {
            Request {
                request_type,
                data,
                sector,
                status_addr,
            }
        }
    }

    #[test]
    fn test_parse_request() {
        let mem: GuestMemoryMmap =
            GuestMemoryMmap::from_ranges(&[(GuestAddress(0), 0x1000_0000)]).unwrap();
        // The `build_desc_chain` function will populate the `NEXT` related flags and field.
        let v = [
            // A device-writable request header descriptor.
            RawDescriptor::from(SplitDescriptor::new(
                0x10_0000,
                0x100,
                VRING_DESC_F_WRITE as u16,
                0,
            )),
            RawDescriptor::from(SplitDescriptor::new(
                0x20_0000,
                0x100,
                VRING_DESC_F_WRITE as u16,
                0,
            )),
            RawDescriptor::from(SplitDescriptor::new(
                0x30_0000,
                0x100,
                VRING_DESC_F_WRITE as u16,
                0,
            )),
        ];
        // Create a queue of max 16 descriptors and a descriptor chain based on the array above.
        let queue = MockSplitQueue::new(&mem, 16);
        let mut chain = queue.build_desc_chain(&v[..3]).unwrap();

        let req_header = RequestHeader {
            request_type: VIRTIO_BLK_T_IN,
            _reserved: 0,
            sector: 2,
        };
        mem.write_obj::<RequestHeader>(req_header, GuestAddress(0x10_0000))
            .unwrap();
        // Request header descriptor should be device-readable.
        assert_eq!(
            Request::parse(&mut chain).unwrap_err(),
            Error::UnexpectedWriteOnlyDescriptor
        );

        let v = [
            RawDescriptor::from(SplitDescriptor::new(0x10_0000, 0x100, 0, 0)),
            RawDescriptor::from(SplitDescriptor::new(
                0x20_0000,
                0x100,
                VRING_DESC_F_WRITE as u16,
                0,
            )),
            // A device-readable request status descriptor.
            RawDescriptor::from(SplitDescriptor::new(0x30_0000, 0x100, 0, 0)),
        ];
        let mut chain = queue.build_desc_chain(&v[..3]).unwrap();

        // Status descriptor should be device-writable.
        assert_eq!(
            Request::parse(&mut chain).unwrap_err(),
            Error::UnexpectedReadOnlyDescriptor
        );

        let v = [
            RawDescriptor::from(SplitDescriptor::new(0x10_0000, 0x100, 0, 0)),
            RawDescriptor::from(SplitDescriptor::new(
                0x20_0000,
                0x100,
                VRING_DESC_F_WRITE as u16,
                0,
            )),
            // Status descriptor with len = 0.
            RawDescriptor::from(SplitDescriptor::new(
                0x30_0000,
                0x0,
                VRING_DESC_F_WRITE as u16,
                0,
            )),
        ];
        let mut chain = queue.build_desc_chain(&v[..3]).unwrap();
        assert_eq!(
            Request::parse(&mut chain).unwrap_err(),
            Error::DescriptorLengthTooSmall
        );

        let v = [
            RawDescriptor::from(SplitDescriptor::new(0x10_0000, 0x100, 0, 0)),
            RawDescriptor::from(SplitDescriptor::new(0x20_0000, 0x100, 0, 0)),
            RawDescriptor::from(SplitDescriptor::new(
                0x30_0000,
                0x100,
                VRING_DESC_F_WRITE as u16,
                0,
            )),
        ];
        let mut chain = queue.build_desc_chain(&v[..3]).unwrap();

        // Flush request with sector != 0.
        let req_header = RequestHeader {
            request_type: VIRTIO_BLK_T_FLUSH,
            _reserved: 0,
            sector: 1,
        };
        mem.write_obj::<RequestHeader>(req_header, GuestAddress(0x10_0000))
            .unwrap();

        // Sector must be 0 for a VIRTIO_BLK_T_FLUSH request.
        assert_eq!(
            Request::parse(&mut chain).unwrap_err(),
            Error::InvalidFlushSector
        );

        let mut chain = queue.build_desc_chain(&v[..3]).unwrap();
        mem.write_obj::<u32>(VIRTIO_BLK_T_IN, GuestAddress(0x10_0000))
            .unwrap();
        // We shouldn't read from a device-readable buffer.
        assert_eq!(
            Request::parse(&mut chain).unwrap_err(),
            Error::UnexpectedReadOnlyDescriptor
        );

        // Invalid status address.
        let v = [
            RawDescriptor::from(SplitDescriptor::new(0x10_0000, 0x100, 0, 0)),
            RawDescriptor::from(SplitDescriptor::new(
                0x20_0000,
                0x100,
                VRING_DESC_F_WRITE as u16,
                0,
            )),
            RawDescriptor::from(SplitDescriptor::new(
                0x30_0000,
                0x200,
                VRING_DESC_F_WRITE as u16,
                0,
            )),
            RawDescriptor::from(SplitDescriptor::new(
                0x1100_0000,
                0x1,
                VRING_DESC_F_WRITE as u16,
                0,
            )),
        ];
        let req_header = RequestHeader {
            request_type: VIRTIO_BLK_T_OUT,
            _reserved: 0,
            sector: 2,
        };
        mem.write_obj::<RequestHeader>(req_header, GuestAddress(0x10_0000))
            .unwrap();

        let mut chain = queue.build_desc_chain(&v[..4]).unwrap();

        // The status descriptor would cause a write beyond capacity.
        assert_eq!(
            Request::parse(&mut chain).unwrap_err(),
            Error::GuestMemory(GuestMemoryError::InvalidGuestAddress(GuestAddress(
                0x1100_0000,
            )))
        );

        // Valid descriptor chain for OUT.
        let v = [
            RawDescriptor::from(SplitDescriptor::new(0x10_0000, 0x10, 0, 0)),
            RawDescriptor::from(SplitDescriptor::new(
                0x20_0000,
                0x100,
                VRING_DESC_F_WRITE as u16,
                0,
            )),
            RawDescriptor::from(SplitDescriptor::new(
                0x30_0000,
                0x200,
                VRING_DESC_F_WRITE as u16,
                0,
            )),
            RawDescriptor::from(SplitDescriptor::new(
                0x40_0000,
                0x1,
                VRING_DESC_F_WRITE as u16,
                0,
            )),
        ];
        let req_header = RequestHeader {
            request_type: VIRTIO_BLK_T_OUT,
            _reserved: 0,
            sector: 2,
        };
        mem.write_obj::<RequestHeader>(req_header, GuestAddress(0x10_0000))
            .unwrap();

        let mut chain = queue.build_desc_chain(&v[..4]).unwrap();

        let request = Request::parse(&mut chain).unwrap();
        let expected_request = Request {
            request_type: RequestType::Out,
            data: vec![
                (GuestAddress(0x20_0000), 0x100),
                (GuestAddress(0x30_0000), 0x200),
            ],
            sector: 2,
            status_addr: GuestAddress(0x40_0000),
        };
        assert_eq!(request, expected_request);
        assert_eq!(request.status_addr(), GuestAddress(0x40_0000));
        assert_eq!(request.total_data_len(), 0x100 + 0x200);

        // Request header with unsupported request type.
        let req_header = RequestHeader {
            request_type: 2,
            _reserved: 0,
            sector: 2,
        };
        mem.write_obj::<RequestHeader>(req_header, GuestAddress(0x10_0000))
            .unwrap();

        let mut chain = queue.build_desc_chain(&v[..4]).unwrap();

        let request = Request::parse(&mut chain).unwrap();
        assert_eq!(request.request_type(), RequestType::Unsupported(2));

        // Valid descriptor chain for FLUSH.
        let v = [
            RawDescriptor::from(SplitDescriptor::new(0x10_0000, 0x100, 0, 0)),
            RawDescriptor::from(SplitDescriptor::new(
                0x40_0000,
                0x100,
                VRING_DESC_F_WRITE as u16,
                0,
            )),
        ];
        let req_header = RequestHeader {
            request_type: VIRTIO_BLK_T_FLUSH,
            _reserved: 0,
            sector: 0,
        };
        mem.write_obj::<RequestHeader>(req_header, GuestAddress(0x10_0000))
            .unwrap();

        let mut chain = queue.build_desc_chain(&v[..2]).unwrap();
        assert!(Request::parse(&mut chain).is_ok());
    }

    const R: u16 = 0;
    const W: u16 = VRING_DESC_F_WRITE as u16;

    // Parses a chain of `(address, length, flags)` descriptors whose device-readable bytes start
    // with a header for `request_type` and sector 2.
    fn parse_layout(request_type: u32, layout: &[(u64, u32, u16)]) -> Result<Request> {
        let mem: GuestMemoryMmap =
            GuestMemoryMmap::from_ranges(&[(GuestAddress(0), 0x1000_0000)]).unwrap();
        let header = RequestHeader {
            request_type,
            _reserved: 0,
            sector: 2,
        };
        let mut left = header.as_slice();
        for &(addr, len, _) in layout.iter().filter(|desc| desc.2 == R) {
            let (part, rest) = left.split_at(left.len().min(len as usize));
            mem.write_slice(part, GuestAddress(addr)).unwrap();
            left = rest;
        }

        let descs: Vec<RawDescriptor> = layout
            .iter()
            .map(|&(addr, len, flags)| {
                RawDescriptor::from(SplitDescriptor::new(addr, len, flags, 0))
            })
            .collect();
        let queue = MockSplitQueue::new(&mem, 32);
        Request::parse(&mut queue.build_desc_chain(&descs).unwrap())
    }

    fn request(request_type: RequestType, data: &[(u64, u32)], status_addr: u64) -> Request {
        let data = data.iter().map(|&(a, len)| (GuestAddress(a), len));
        Request::new(request_type, data.collect(), 2, GuestAddress(status_addr))
    }

    #[test]
    fn test_parse_read_layouts() {
        let parse = |layout: &[_]| parse_layout(VIRTIO_BLK_T_IN, layout).unwrap();
        let (hdr, buf) = (0x10_0000, 0x20_0000);

        // One descriptor for each element.
        assert_eq!(
            parse(&[(hdr, 16, R), (buf, 512, W), (0x30_0000, 1, W)]),
            request(RequestType::In, &[(buf, 512)], 0x30_0000)
        );
        // The data and the status in one descriptor.
        assert_eq!(
            parse(&[(hdr, 16, R), (buf, 513, W)]),
            request(RequestType::In, &[(buf, 512)], buf + 512)
        );
        // The end of the data and the status in one descriptor.
        assert_eq!(
            parse(&[(hdr, 16, R), (buf, 100, W), (0x30_0000, 413, W)]),
            request(
                RequestType::In,
                &[(buf, 100), (0x30_0000, 412)],
                0x30_0000 + 412
            )
        );
        // The header in several descriptors, one of them empty.
        assert_eq!(
            parse(&[
                (hdr, 3, R),
                (0x11_0000, 0, R),
                (0x12_0000, 13, R),
                (buf, 513, W)
            ]),
            request(RequestType::In, &[(buf, 512)], buf + 512)
        );
        // A descriptor for each byte of the header.
        let mut layout: Vec<_> = (0..16).map(|i| (hdr + 0x100 * i, 1, R)).collect();
        layout.push((buf, 513, W));
        assert_eq!(
            parse(&layout),
            request(RequestType::In, &[(buf, 512)], buf + 512)
        );
    }

    #[test]
    fn test_parse_long_header_descriptor() {
        // The device writes the data, so the rest of the descriptor of the header is ignored.
        for (t, request_type) in [
            (VIRTIO_BLK_T_IN, RequestType::In),
            (VIRTIO_BLK_T_GET_ID, RequestType::GetDeviceID),
        ] {
            assert_eq!(
                parse_layout(t, &[(0x10_0000, 0x100, R), (0x20_0000, 21, W)]).unwrap(),
                request(request_type, &[(0x20_0000, 20)], 0x20_0000 + 20)
            );
        }
    }

    #[test]
    fn test_parse_write_layouts() {
        let parse = |layout: &[_]| parse_layout(VIRTIO_BLK_T_OUT, layout).unwrap();
        let (hdr, buf, status) = (0x10_0000, 0x20_0000, 0x30_0000);

        // One descriptor for each element.
        assert_eq!(
            parse(&[(hdr, 16, R), (buf, 512, R), (status, 1, W)]),
            request(RequestType::Out, &[(buf, 512)], status)
        );
        // The header and the data in one descriptor.
        assert_eq!(
            parse(&[(hdr, 16 + 512, R), (status, 1, W)]),
            request(RequestType::Out, &[(hdr + 16, 512)], status)
        );
        // The end of the header and the start of the data in one descriptor.
        assert_eq!(
            parse(&[
                (hdr, 10, R),
                (0x11_0000, 106, R),
                (buf, 412, R),
                (status, 1, W)
            ]),
            request(
                RequestType::Out,
                &[(0x11_0000 + 6, 100), (buf, 412)],
                status
            )
        );
    }

    #[test]
    fn test_parse_flush_layouts() {
        let mem: GuestMemoryMmap =
            GuestMemoryMmap::from_ranges(&[(GuestAddress(0), 0x1000_0000)]).unwrap();
        mem.write_obj::<u32>(VIRTIO_BLK_T_FLUSH, GuestAddress(0x10_0000))
            .unwrap();
        let descs =
            [(0x10_0000, 8, R), (0x11_0000, 8, R), (0x30_0000, 1, W)].map(|(addr, len, flags)| {
                RawDescriptor::from(SplitDescriptor::new(addr, len, flags, 0))
            });
        let queue = MockSplitQueue::new(&mem, 16);
        let request = Request::parse(&mut queue.build_desc_chain(&descs).unwrap()).unwrap();
        assert_eq!(request.request_type(), RequestType::Flush);
        assert!(request.data().is_empty());
        assert_eq!(request.status_addr(), GuestAddress(0x30_0000));
    }

    #[test]
    fn test_parse_invalid_layouts() {
        let (hdr, buf, status) = (0x10_0000, 0x20_0000, 0x30_0000);
        let parse = |t, layout: &[_]| parse_layout(t, layout).unwrap_err();

        // The chain ends inside of the header, or right after it.
        assert_eq!(
            parse(VIRTIO_BLK_T_IN, &[(hdr, 15, R)]),
            Error::DescriptorChainTooShort
        );
        assert_eq!(
            parse(VIRTIO_BLK_T_IN, &[(hdr, 16, R)]),
            Error::DescriptorChainTooShort
        );
        // The device-readable bytes are shorter than the header.
        assert_eq!(
            parse(VIRTIO_BLK_T_IN, &[(hdr, 15, R), (buf, 513, W)]),
            Error::UnexpectedWriteOnlyDescriptor
        );
        // No device-writable byte for the status.
        assert_eq!(
            parse(VIRTIO_BLK_T_OUT, &[(hdr, 16 + 512, R), (status, 0, W)]),
            Error::DescriptorLengthTooSmall
        );
        assert_eq!(
            parse(VIRTIO_BLK_T_OUT, &[(hdr, 16, R), (buf, 512, R)]),
            Error::UnexpectedReadOnlyDescriptor
        );
        // A device-readable descriptor after a device-writable one.
        assert_eq!(
            parse(
                VIRTIO_BLK_T_OUT,
                &[
                    (hdr, 16, R),
                    (buf, 512, W),
                    (0x21_0000, 512, R),
                    (status, 1, W)
                ]
            ),
            Error::UnexpectedReadOnlyDescriptor
        );
        // A descriptor with device-readable data in a read request.
        assert_eq!(
            parse(
                VIRTIO_BLK_T_IN,
                &[(hdr, 16, R), (buf, 512, R), (status, 1, W)]
            ),
            Error::UnexpectedReadOnlyDescriptor
        );
        // The descriptor ends beyond the guest memory, and beyond the address space.
        assert_eq!(
            parse(VIRTIO_BLK_T_IN, &[(hdr, 16, R), (0xfff_ff00, 513, W)]),
            Error::GuestMemory(GuestMemoryError::InvalidGuestAddress(GuestAddress(
                0x1000_0100
            )))
        );
        assert_eq!(
            parse(VIRTIO_BLK_T_IN, &[(hdr, 16, R), (u64::MAX - 10, 513, W)]),
            Error::GuestMemory(GuestMemoryError::InvalidGuestAddress(GuestAddress(
                u64::MAX - 10
            )))
        );
    }
}
