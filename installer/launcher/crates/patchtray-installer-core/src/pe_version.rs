//! Pure, safe, bounds-checked Windows PE ProductVersion parser.
//!
//! Parses the numeric `VS_FIXEDFILEINFO` embedded in the PE resource directory
//! without unsafe pointer casts or path-based Win32 APIs (`GetFileVersionInfo`).
//! Enforces canonical `major.minor.patch.0` version constraints.

#![allow(dead_code)]

use crate::FatalErrorCode;

/// Resource type ID for version information (`RT_VERSION`).
const RT_VERSION: u32 = 16;

/// Canonical resource name ID for the main version resource.
const VERSION_NAME_ID: u32 = 1;

/// High bit flag in PE resource directory entries.
///
/// In name/ID field: indicates high-bit named string entry vs numeric ID.
/// In offset field: indicates high-bit subdirectory offset vs leaf data entry offset.
const RESOURCE_SUBDIRECTORY_MASK: u32 = 0x8000_0000;

/// `VS_FIXEDFILEINFO` signature magic (`0xFEEF04BD`).
const VS_FFI_SIGNATURE: u32 = 0xFEEF_04BD;

/// UTF-16LE encoding of `"VS_VERSION_INFO\0"` (16 code units = 32 bytes).
const VS_VERSION_INFO_KEY: [u8; 32] = [
    b'V', 0, b'S', 0, b'_', 0, b'V', 0, b'E', 0, b'R', 0, b'S', 0, b'I', 0, b'O', 0, b'N', 0, b'_',
    0, b'I', 0, b'N', 0, b'F', 0, b'O', 0, 0, 0,
];

/// Minimum length of a valid `VS_VERSIONINFO` block with a `VS_FIXEDFILEINFO` value:
/// - `wLength` (2 bytes)
/// - `wValueLength` (2 bytes)
/// - `wType` (2 bytes)
/// - `szKey` (32 bytes)
/// - Padding to 4-byte boundary (2 bytes)
/// - `VS_FIXEDFILEINFO` (52 bytes)
/// Total = 92 bytes.
const MIN_VERSION_INFO_LEN: usize = 92;

/// Fixed size of `VS_FIXEDFILEINFO` struct in bytes.
const VS_FIXEDFILEINFO_SIZE: usize = 52;

/// COFF machine type for x86 (32-bit).
const IMAGE_FILE_MACHINE_I386: u16 = 0x014C;

/// COFF machine type for x64 / AMD64 (64-bit).
const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;

/// Optional header magic for PE32 (32-bit).
const PE32_MAGIC: u16 = 0x010B;

/// Optional header magic for PE32+ (64-bit).
const PE32_PLUS_MAGIC: u16 = 0x020B;

/// Parsed section header descriptor for RVA-to-file-offset translation.
#[derive(Debug, Clone, Copy)]
struct PeSection {
    virtual_address: u32,
    raw_data_offset: u32,
    raw_data_size: u32,
}

/// Safely read a `u16` in little-endian byte order from `slice` at `offset`.
#[inline]
fn read_u16_le(slice: &[u8], offset: usize) -> Result<u16, FatalErrorCode> {
    let end = offset
        .checked_add(2)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
    let bytes = slice
        .get(offset..end)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

/// Safely read a `u32` in little-endian byte order from `slice` at `offset`.
#[inline]
fn read_u32_le(slice: &[u8], offset: usize) -> Result<u32, FatalErrorCode> {
    let end = offset
        .checked_add(4)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
    let bytes = slice
        .get(offset..end)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// Translates a Relative Virtual Address (RVA) range `[rva, rva + len)` into a file offset
/// within the raw PE byte slice, ensuring it is uniquely and entirely contained within a valid section.
fn rva_to_file_offset(
    sections: &[PeSection],
    pe_len: usize,
    rva: u32,
    len: u32,
) -> Result<usize, FatalErrorCode> {
    if len == 0 {
        return Err(FatalErrorCode::PayloadAppVersionUnsupported);
    }
    let rva_end = rva
        .checked_add(len)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;

    let mut found_offset: Option<usize> = None;

    for sec in sections {
        let sec_va_start = sec.virtual_address;
        let sec_raw_size = sec.raw_data_size;
        let sec_raw_start = sec.raw_data_offset;

        let sec_va_end = sec_va_start
            .checked_add(sec_raw_size)
            .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;

        if rva >= sec_va_start && rva_end <= sec_va_end {
            if found_offset.is_some() {
                // Ambiguous match across multiple sections
                return Err(FatalErrorCode::PayloadAppVersionUnsupported);
            }

            let offset_in_sec = rva
                .checked_sub(sec_va_start)
                .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
            let file_offset = sec_raw_start
                .checked_add(offset_in_sec)
                .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
            let file_end = file_offset
                .checked_add(len)
                .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;

            let file_end_usize = usize::try_from(file_end)
                .map_err(|_| FatalErrorCode::PayloadAppVersionUnsupported)?;
            let file_offset_usize = usize::try_from(file_offset)
                .map_err(|_| FatalErrorCode::PayloadAppVersionUnsupported)?;

            if file_end_usize <= pe_len {
                found_offset = Some(file_offset_usize);
            } else {
                return Err(FatalErrorCode::PayloadAppVersionUnsupported);
            }
        }
    }

    found_offset.ok_or(FatalErrorCode::PayloadAppVersionUnsupported)
}

/// Reads and validates an `IMAGE_RESOURCE_DIRECTORY` header and returns:
/// `(number_of_named_entries, number_of_id_entries, entries_start_offset)`
fn read_resource_directory(
    res_slice: &[u8],
    dir_offset: usize,
) -> Result<(u16, u16, usize), FatalErrorCode> {
    let header_end = dir_offset
        .checked_add(16)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
    let dir_header = res_slice
        .get(dir_offset..header_end)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;

    let named_entries = u16::from_le_bytes([dir_header[12], dir_header[13]]);
    let id_entries = u16::from_le_bytes([dir_header[14], dir_header[15]]);
    let entries_start = header_end;

    let total_entries = (named_entries as usize)
        .checked_add(id_entries as usize)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
    let total_bytes = total_entries
        .checked_mul(8)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
    let entries_end = entries_start
        .checked_add(total_bytes)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;

    if entries_end > res_slice.len() {
        return Err(FatalErrorCode::PayloadAppVersionUnsupported);
    }

    Ok((named_entries, id_entries, entries_start))
}

/// Parses the canonical `ProductVersion` from the raw bytes of a Portable Executable (PE).
///
/// Implements pure, safe, bounds-checked parsing over the PE headers and resource directory tree:
/// 1. Verifies DOS header signature (`MZ`) and `e_lfanew` offset.
/// 2. Verifies PE signature (`PE\0\0`) and COFF header machine type.
/// 3. Validates COFF machine and optional header magic pairing:
///    - x86 (`0x014C`) paired strictly with PE32 (`0x010B`)
///    - x64 (`0x8664`) paired strictly with PE32+ (`0x020B`)
/// 4. Extracts and bounds-checks the resource data directory entry (index 2).
/// 5. Validates section table bounds, non-zero sizes, and strictly rejects overlapping raw or virtual section ranges.
/// 6. Traverses the resource directory hierarchy:
///    - Type Level: Exactly one entry for `RT_VERSION` (ID 16), rejecting named or duplicate entries.
///    - Name Level: Exactly one numeric entry for ID 1, rejecting named or conflicting candidates.
///    - Language Level: Exactly one numeric language entry, rejecting named or ambiguous entries.
/// 7. Locates the `VS_VERSIONINFO` resource data leaf, validates `wType == 0`, exact `wValueLength == 52`,
///    canonical zero alignment padding, key (`VS_VERSION_INFO`), and `VS_FIXEDFILEINFO` signature (`0xFEEF04BD`).
/// 8. Normalizes `dwProductVersionMS` and `dwProductVersionLS` into `major.minor.patch`, enforcing
///    that the fourth (build) component is exactly zero.
///
/// Returns `FatalErrorCode::PayloadAppVersionUnsupported` on any parsing failure, corrupt
/// structural layout, missing version resource, or noncanonical version component.
pub(crate) fn parse_product_version(pe_bytes: &[u8]) -> Result<semver::Version, FatalErrorCode> {
    // 1. DOS Header Validation
    if pe_bytes.len() < 64 {
        return Err(FatalErrorCode::PayloadAppVersionUnsupported);
    }
    if pe_bytes.get(0..2) != Some(b"MZ") {
        return Err(FatalErrorCode::PayloadAppVersionUnsupported);
    }

    let e_lfanew = i32::from_le_bytes(
        pe_bytes
            .get(0x3C..0x40)
            .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?
            .try_into()
            .map_err(|_| FatalErrorCode::PayloadAppVersionUnsupported)?,
    );
    if e_lfanew < 64 {
        return Err(FatalErrorCode::PayloadAppVersionUnsupported);
    }
    let pe_offset =
        usize::try_from(e_lfanew).map_err(|_| FatalErrorCode::PayloadAppVersionUnsupported)?;

    // 2. PE Signature Validation
    let pe_sig_end = pe_offset
        .checked_add(4)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
    let pe_sig = pe_bytes
        .get(pe_offset..pe_sig_end)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
    if pe_sig != b"PE\0\0" {
        return Err(FatalErrorCode::PayloadAppVersionUnsupported);
    }

    // 3. COFF File Header (20 bytes)
    let coff_offset = pe_sig_end;
    let machine_offset = coff_offset;
    let machine = read_u16_le(pe_bytes, machine_offset)?;

    let num_sections_offset = coff_offset
        .checked_add(2)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
    let number_of_sections = read_u16_le(pe_bytes, num_sections_offset)? as usize;
    if number_of_sections == 0 || number_of_sections > 96 {
        return Err(FatalErrorCode::PayloadAppVersionUnsupported);
    }

    let opt_hdr_size_offset = coff_offset
        .checked_add(16)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
    let size_of_optional_header = read_u16_le(pe_bytes, opt_hdr_size_offset)? as usize;

    // 4. Optional Header (PE32 / PE32+)
    let opt_header_offset = coff_offset
        .checked_add(20)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
    let opt_header_end = opt_header_offset
        .checked_add(size_of_optional_header)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
    if opt_header_end > pe_bytes.len() {
        return Err(FatalErrorCode::PayloadAppVersionUnsupported);
    }

    let magic = read_u16_le(pe_bytes, opt_header_offset)?;
    let (rva_sizes_offset, data_dir_offset) = match (machine, magic) {
        (IMAGE_FILE_MACHINE_I386, PE32_MAGIC) => {
            // PE32 (32-bit x86)
            if size_of_optional_header < 96 {
                return Err(FatalErrorCode::PayloadAppVersionUnsupported);
            }
            let rva_off = opt_header_offset
                .checked_add(92)
                .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
            let data_off = opt_header_offset
                .checked_add(96)
                .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
            (rva_off, data_off)
        }
        (IMAGE_FILE_MACHINE_AMD64, PE32_PLUS_MAGIC) => {
            // PE32+ (64-bit x64)
            if size_of_optional_header < 112 {
                return Err(FatalErrorCode::PayloadAppVersionUnsupported);
            }
            let rva_off = opt_header_offset
                .checked_add(108)
                .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
            let data_off = opt_header_offset
                .checked_add(112)
                .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
            (rva_off, data_off)
        }
        // Strict rejection of mismatched or unsupported machine/magic pairs
        _ => return Err(FatalErrorCode::PayloadAppVersionUnsupported),
    };

    let number_of_rva_and_sizes = read_u32_le(pe_bytes, rva_sizes_offset)? as usize;
    // Resource directory is index 2 -> requires at least 3 data directory entries
    if number_of_rva_and_sizes < 3 {
        return Err(FatalErrorCode::PayloadAppVersionUnsupported);
    }

    let res_dir_entry_offset = data_dir_offset
        .checked_add(16)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
    let res_dir_entry_end = res_dir_entry_offset
        .checked_add(8)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
    if res_dir_entry_end > opt_header_end {
        return Err(FatalErrorCode::PayloadAppVersionUnsupported);
    }

    let res_dir_rva = read_u32_le(pe_bytes, res_dir_entry_offset)?;
    let res_dir_size_offset = res_dir_entry_offset
        .checked_add(4)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
    let res_dir_size = read_u32_le(pe_bytes, res_dir_size_offset)?;
    if res_dir_rva == 0 || res_dir_size == 0 {
        return Err(FatalErrorCode::PayloadAppVersionUnsupported);
    }

    // 5. Section Table & Overlap Validation
    let sections_offset = opt_header_end;
    let sections_total_size = number_of_sections
        .checked_mul(40)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
    let sections_end = sections_offset
        .checked_add(sections_total_size)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
    if sections_end > pe_bytes.len() {
        return Err(FatalErrorCode::PayloadAppVersionUnsupported);
    }

    let mut sections = Vec::with_capacity(number_of_sections);
    for i in 0..number_of_sections {
        let i_stride = i
            .checked_mul(40)
            .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
        let sec_off = sections_offset
            .checked_add(i_stride)
            .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;

        let va_off = sec_off
            .checked_add(12)
            .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
        let raw_sz_off = sec_off
            .checked_add(16)
            .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
        let raw_off_off = sec_off
            .checked_add(20)
            .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;

        let virtual_address = read_u32_le(pe_bytes, va_off)?;
        let raw_data_size = read_u32_le(pe_bytes, raw_sz_off)?;
        let raw_data_offset = read_u32_le(pe_bytes, raw_off_off)?;

        // Validate sane non-zero section bounds
        if virtual_address == 0 || raw_data_size == 0 || raw_data_offset == 0 {
            return Err(FatalErrorCode::PayloadAppVersionUnsupported);
        }

        let raw_end = raw_data_offset
            .checked_add(raw_data_size)
            .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
        let va_end = virtual_address
            .checked_add(raw_data_size)
            .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
        let _ = va_end;

        if (raw_end as usize) > pe_bytes.len() {
            return Err(FatalErrorCode::PayloadAppVersionUnsupported);
        }

        sections.push(PeSection {
            virtual_address,
            raw_data_offset,
            raw_data_size,
        });
    }

    // Reject overlapping raw ranges and overlapping virtual ranges across sections
    for i in 0..sections.len() {
        let sec_i = &sections[i];
        let raw_i_start = sec_i.raw_data_offset;
        let raw_i_end = raw_i_start
            .checked_add(sec_i.raw_data_size)
            .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
        let va_i_start = sec_i.virtual_address;
        let va_i_end = va_i_start
            .checked_add(sec_i.raw_data_size)
            .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;

        for j in (i + 1)..sections.len() {
            let sec_j = &sections[j];
            let raw_j_start = sec_j.raw_data_offset;
            let raw_j_end = raw_j_start
                .checked_add(sec_j.raw_data_size)
                .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
            let va_j_start = sec_j.virtual_address;
            let va_j_end = va_j_start
                .checked_add(sec_j.raw_data_size)
                .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;

            // Check raw range overlap: [raw_i_start, raw_i_end) vs [raw_j_start, raw_j_end)
            if raw_i_start < raw_j_end && raw_j_start < raw_i_end {
                return Err(FatalErrorCode::PayloadAppVersionUnsupported);
            }

            // Check virtual range overlap: [va_i_start, va_i_end) vs [va_j_start, va_j_end)
            if va_i_start < va_j_end && va_j_start < va_i_end {
                return Err(FatalErrorCode::PayloadAppVersionUnsupported);
            }
        }
    }

    // 6. Map Resource Tree Root to File Bytes
    let res_root_file_offset =
        rva_to_file_offset(&sections, pe_bytes.len(), res_dir_rva, res_dir_size)?;
    let res_root_file_end = res_root_file_offset
        .checked_add(res_dir_size as usize)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
    let res_slice = pe_bytes
        .get(res_root_file_offset..res_root_file_end)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;

    // 7. Resource Directory Traversal

    // Level 1: Type == 16 (RT_VERSION)
    let (named1, id1, entries1_off) = read_resource_directory(res_slice, 0)?;
    let total1 = (named1 as usize)
        .checked_add(id1 as usize)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
    let mut version_dir_offset: Option<usize> = None;

    for i in 0..total1 {
        let i_stride = i
            .checked_mul(8)
            .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
        let entry_off = entries1_off
            .checked_add(i_stride)
            .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
        let data_subdir_off = entry_off
            .checked_add(4)
            .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;

        let name_or_id = read_u32_le(res_slice, entry_off)?;
        let data_or_subdir = read_u32_le(res_slice, data_subdir_off)?;

        if (name_or_id & RESOURCE_SUBDIRECTORY_MASK) == 0 && name_or_id == RT_VERSION {
            if version_dir_offset.is_some() {
                // Ambiguous duplicate RT_VERSION entry
                return Err(FatalErrorCode::PayloadAppVersionUnsupported);
            }
            if (data_or_subdir & RESOURCE_SUBDIRECTORY_MASK) == 0 {
                // RT_VERSION must point to a subdirectory
                return Err(FatalErrorCode::PayloadAppVersionUnsupported);
            }
            let raw_sub_offset = data_or_subdir & !RESOURCE_SUBDIRECTORY_MASK;
            let sub_offset = usize::try_from(raw_sub_offset)
                .map_err(|_| FatalErrorCode::PayloadAppVersionUnsupported)?;
            version_dir_offset = Some(sub_offset);
        }
    }
    let level2_dir_offset =
        version_dir_offset.ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;

    // Level 2: Name == 1
    let (named2, id2, entries2_off) = read_resource_directory(res_slice, level2_dir_offset)?;
    if named2 > 0 {
        // Reject named entries under RT_VERSION to avoid attacker-controlled ambiguity
        return Err(FatalErrorCode::PayloadAppVersionUnsupported);
    }
    if id2 != 1 {
        // Reject multiple or conflicting candidate name entries
        return Err(FatalErrorCode::PayloadAppVersionUnsupported);
    }

    let entry2_off = entries2_off;
    let data_subdir2_off = entry2_off
        .checked_add(4)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
    let name_or_id2 = read_u32_le(res_slice, entry2_off)?;
    let data_or_subdir2 = read_u32_le(res_slice, data_subdir2_off)?;

    if (name_or_id2 & RESOURCE_SUBDIRECTORY_MASK) != 0 || name_or_id2 != VERSION_NAME_ID {
        return Err(FatalErrorCode::PayloadAppVersionUnsupported);
    }
    if (data_or_subdir2 & RESOURCE_SUBDIRECTORY_MASK) == 0 {
        // Name level must point to a language subdirectory
        return Err(FatalErrorCode::PayloadAppVersionUnsupported);
    }
    let raw_level3_offset = data_or_subdir2 & !RESOURCE_SUBDIRECTORY_MASK;
    let level3_dir_offset = usize::try_from(raw_level3_offset)
        .map_err(|_| FatalErrorCode::PayloadAppVersionUnsupported)?;

    // Level 3: Language (bounded numeric entry)
    let (named3, id3, entries3_off) = read_resource_directory(res_slice, level3_dir_offset)?;
    if named3 > 0 || id3 != 1 {
        // Reject multiple conflicting languages or named language entries
        return Err(FatalErrorCode::PayloadAppVersionUnsupported);
    }

    let entry3_off = entries3_off;
    let data_subdir3_off = entry3_off
        .checked_add(4)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
    let name_or_id3 = read_u32_le(res_slice, entry3_off)?;
    let data_or_subdir3 = read_u32_le(res_slice, data_subdir3_off)?;

    if (name_or_id3 & RESOURCE_SUBDIRECTORY_MASK) != 0 {
        // Must be numeric language ID
        return Err(FatalErrorCode::PayloadAppVersionUnsupported);
    }
    if (data_or_subdir3 & RESOURCE_SUBDIRECTORY_MASK) != 0 {
        // Must be a data leaf entry, not a subdirectory
        return Err(FatalErrorCode::PayloadAppVersionUnsupported);
    }
    let raw_data_entry_offset = data_or_subdir3 & !RESOURCE_SUBDIRECTORY_MASK;
    let data_entry_offset = usize::try_from(raw_data_entry_offset)
        .map_err(|_| FatalErrorCode::PayloadAppVersionUnsupported)?;

    // 8. IMAGE_RESOURCE_DATA_ENTRY
    let data_entry_end = data_entry_offset
        .checked_add(16)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
    let data_entry_bytes = res_slice
        .get(data_entry_offset..data_entry_end)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
    let raw_data_rva = u32::from_le_bytes([
        data_entry_bytes[0],
        data_entry_bytes[1],
        data_entry_bytes[2],
        data_entry_bytes[3],
    ]);
    let raw_data_size = u32::from_le_bytes([
        data_entry_bytes[4],
        data_entry_bytes[5],
        data_entry_bytes[6],
        data_entry_bytes[7],
    ]);

    if (raw_data_size as usize) < MIN_VERSION_INFO_LEN {
        return Err(FatalErrorCode::PayloadAppVersionUnsupported);
    }

    let ver_file_offset =
        rva_to_file_offset(&sections, pe_bytes.len(), raw_data_rva, raw_data_size)?;
    let ver_file_end = ver_file_offset
        .checked_add(raw_data_size as usize)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
    let ver_bytes = pe_bytes
        .get(ver_file_offset..ver_file_end)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;

    // 9. Parse VS_VERSIONINFO Header
    let w_length = read_u16_le(ver_bytes, 0)? as usize;
    let w_value_length = read_u16_le(ver_bytes, 2)? as usize;
    let w_type = read_u16_le(ver_bytes, 4)?;

    // Root VS_VERSIONINFO containing VS_FIXEDFILEINFO must have wType == 0 (binary)
    if w_type != 0 {
        return Err(FatalErrorCode::PayloadAppVersionUnsupported);
    }

    if w_length < MIN_VERSION_INFO_LEN || w_length > ver_bytes.len() {
        return Err(FatalErrorCode::PayloadAppVersionUnsupported);
    }

    // Root VS_FIXEDFILEINFO must have exact wValueLength == 52
    if w_value_length != VS_FIXEDFILEINFO_SIZE {
        return Err(FatalErrorCode::PayloadAppVersionUnsupported);
    }

    // Verify key matches UTF-16LE "VS_VERSION_INFO\0"
    let key_bytes = ver_bytes
        .get(6..38)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
    if key_bytes != VS_VERSION_INFO_KEY {
        return Err(FatalErrorCode::PayloadAppVersionUnsupported);
    }

    // Validate canonical two-byte DWORD alignment padding (offsets 38 and 39) is zero
    let pad0 = *ver_bytes
        .get(38)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
    let pad1 = *ver_bytes
        .get(39)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
    if pad0 != 0 || pad1 != 0 {
        return Err(FatalErrorCode::PayloadAppVersionUnsupported);
    }

    // Value (VS_FIXEDFILEINFO) is 32-bit aligned after szKey (38 aligned up -> 40)
    let fixed_info_offset = 40usize;
    let fixed_info_end = fixed_info_offset
        .checked_add(VS_FIXEDFILEINFO_SIZE)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;
    if fixed_info_end > w_length {
        return Err(FatalErrorCode::PayloadAppVersionUnsupported);
    }

    let fixed_info = ver_bytes
        .get(fixed_info_offset..fixed_info_end)
        .ok_or(FatalErrorCode::PayloadAppVersionUnsupported)?;

    // Verify dwSignature == 0xFEEF04BD
    let signature =
        u32::from_le_bytes([fixed_info[0], fixed_info[1], fixed_info[2], fixed_info[3]]);
    if signature != VS_FFI_SIGNATURE {
        return Err(FatalErrorCode::PayloadAppVersionUnsupported);
    }

    // Extract ProductVersion numbers from VS_FIXEDFILEINFO
    // Offset 16: dwProductVersionMS (Major high 16, Minor low 16)
    // Offset 20: dwProductVersionLS (Patch high 16, Build low 16)
    let product_version_ms = u32::from_le_bytes([
        fixed_info[16],
        fixed_info[17],
        fixed_info[18],
        fixed_info[19],
    ]);
    let product_version_ls = u32::from_le_bytes([
        fixed_info[20],
        fixed_info[21],
        fixed_info[22],
        fixed_info[23],
    ]);

    let major = (product_version_ms >> 16) as u64;
    let minor = (product_version_ms & 0xFFFF) as u64;
    let patch = (product_version_ls >> 16) as u64;
    let build = (product_version_ls & 0xFFFF) as u64;

    // Normalization rule: fourth/build component must be zero
    if build != 0 {
        return Err(FatalErrorCode::PayloadAppVersionUnsupported);
    }

    Ok(semver::Version::new(major, minor, patch))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Helper to assemble a synthetic valid PE32+ (or PE32) binary containing
    /// a well-formed resource directory tree with `VS_VERSIONINFO`.
    struct SyntheticPeBuilder {
        is_pe32_plus: bool,
        machine: Option<u16>,
        magic: Option<u16>,
        major: u16,
        minor: u16,
        patch: u16,
        build: u16,
        custom_type_id: Option<u32>,
        extra_type_entry: bool,
        named_type_entry: bool,
        custom_name_id: Option<u32>,
        named_name_entry: bool,
        extra_name_entry: bool,
        custom_lang_id: Option<u32>,
        named_lang_entry: bool,
        extra_lang_entry: bool,
        custom_signature: Option<u32>,
        custom_key: Option<[u8; 32]>,
        w_type: u16,
        padding_bytes: [u8; 2],
        corrupt_w_length: Option<u16>,
        corrupt_w_value_length: Option<u16>,
        truncate_bytes: usize,
        corrupt_section_bounds: bool,
        zero_section_raw_size: bool,
        zero_section_va: bool,
        overlapping_raw_sections: bool,
        overlapping_va_sections: bool,
    }

    impl SyntheticPeBuilder {
        fn new_pe64(major: u16, minor: u16, patch: u16, build: u16) -> Self {
            Self {
                is_pe32_plus: true,
                machine: None,
                magic: None,
                major,
                minor,
                patch,
                build,
                custom_type_id: None,
                extra_type_entry: false,
                named_type_entry: false,
                custom_name_id: None,
                named_name_entry: false,
                extra_name_entry: false,
                custom_lang_id: None,
                named_lang_entry: false,
                extra_lang_entry: false,
                custom_signature: None,
                custom_key: None,
                w_type: 0,
                padding_bytes: [0, 0],
                corrupt_w_length: None,
                corrupt_w_value_length: None,
                truncate_bytes: 0,
                corrupt_section_bounds: false,
                zero_section_raw_size: false,
                zero_section_va: false,
                overlapping_raw_sections: false,
                overlapping_va_sections: false,
            }
        }

        fn new_pe32(major: u16, minor: u16, patch: u16, build: u16) -> Self {
            let mut s = Self::new_pe64(major, minor, patch, build);
            s.is_pe32_plus = false;
            s
        }

        fn build_bytes(self) -> Vec<u8> {
            let mut pe = Vec::new();

            // DOS Header (64 bytes)
            pe.extend_from_slice(b"MZ");
            pe.resize(0x3C, 0);
            let e_lfanew = 64u32;
            pe.extend_from_slice(&e_lfanew.to_le_bytes()); // Offset 0x3C..0x40

            // PE Signature (4 bytes) at offset 64
            pe.extend_from_slice(b"PE\0\0");

            // COFF Header (20 bytes)
            let default_machine = if self.is_pe32_plus {
                IMAGE_FILE_MACHINE_AMD64
            } else {
                IMAGE_FILE_MACHINE_I386
            };
            let machine = self.machine.unwrap_or(default_machine);
            pe.extend_from_slice(&machine.to_le_bytes()); // Machine

            let num_sections = if self.overlapping_raw_sections || self.overlapping_va_sections {
                2u16
            } else {
                1u16
            };
            pe.extend_from_slice(&num_sections.to_le_bytes()); // NumberOfSections
            pe.extend_from_slice(&0u32.to_le_bytes()); // TimeDateStamp
            pe.extend_from_slice(&0u32.to_le_bytes()); // PointerToSymbolTable
            pe.extend_from_slice(&0u32.to_le_bytes()); // NumberOfSymbols

            let opt_header_size = if self.is_pe32_plus { 240u16 } else { 224u16 };
            pe.extend_from_slice(&opt_header_size.to_le_bytes()); // SizeOfOptionalHeader
            pe.extend_from_slice(&0x0002u16.to_le_bytes()); // Characteristics

            // Optional Header
            let opt_start = pe.len();
            let default_magic = if self.is_pe32_plus {
                PE32_PLUS_MAGIC
            } else {
                PE32_MAGIC
            };
            let magic = self.magic.unwrap_or(default_magic);
            pe.extend_from_slice(&magic.to_le_bytes()); // Magic

            // Pad up to NumberOfRvaAndSizes offset
            let rva_sizes_offset = if self.is_pe32_plus { 108 } else { 92 };
            pe.resize(opt_start + rva_sizes_offset, 0);
            pe.extend_from_slice(&16u32.to_le_bytes()); // NumberOfRvaAndSizes = 16

            // Data directories (16 entries * 8 bytes = 128 bytes)
            // Index 0 (Export): 0, 0
            pe.extend_from_slice(&[0u8; 8]);
            // Index 1 (Import): 0, 0
            pe.extend_from_slice(&[0u8; 8]);

            // Index 2 (Resource): RVA 0x2000, size 0x1000
            let res_rva = 0x2000u32;
            let res_size = 0x1000u32;
            pe.extend_from_slice(&res_rva.to_le_bytes());
            pe.extend_from_slice(&res_size.to_le_bytes());

            // Fill remaining 13 directories
            pe.resize(opt_start + (opt_header_size as usize), 0);

            // Section Header 1 (.rsrc, 40 bytes)
            let mut sec_name = [0u8; 8];
            sec_name[..5].copy_from_slice(b".rsrc");
            pe.extend_from_slice(&sec_name);
            pe.extend_from_slice(&0x1000u32.to_le_bytes()); // VirtualSize = 0x1000
            let sec1_va = if self.zero_section_va {
                0u32
            } else {
                0x2000u32
            };
            pe.extend_from_slice(&sec1_va.to_le_bytes()); // VirtualAddress = 0x2000
            let raw_size = if self.zero_section_raw_size {
                0u32
            } else if self.corrupt_section_bounds {
                0x100u32
            } else {
                0x1000u32
            };
            pe.extend_from_slice(&raw_size.to_le_bytes()); // SizeOfRawData
            let raw_offset = 0x400u32;
            pe.extend_from_slice(&raw_offset.to_le_bytes()); // PointerToRawData
            pe.extend_from_slice(&[0u8; 12]); // Relocations, LineNumbers, etc.
            pe.extend_from_slice(&0x40000040u32.to_le_bytes()); // Characteristics

            if self.overlapping_raw_sections {
                // Section 2 overlaps raw file range [0x400, 0x1400)
                let mut sec2_name = [0u8; 8];
                sec2_name[..5].copy_from_slice(b".data");
                pe.extend_from_slice(&sec2_name);
                pe.extend_from_slice(&0x1000u32.to_le_bytes());
                pe.extend_from_slice(&0x4000u32.to_le_bytes()); // VA 0x4000 (no VA overlap)
                pe.extend_from_slice(&0x1000u32.to_le_bytes());
                pe.extend_from_slice(&0x800u32.to_le_bytes()); // Raw 0x800..0x1800 (OVERLAPS 0x400..0x1400)
                pe.extend_from_slice(&[0u8; 12]);
                pe.extend_from_slice(&0xC0000040u32.to_le_bytes());
            } else if self.overlapping_va_sections {
                // Section 2 overlaps VA range [0x2000, 0x3000)
                let mut sec2_name = [0u8; 8];
                sec2_name[..5].copy_from_slice(b".data");
                pe.extend_from_slice(&sec2_name);
                pe.extend_from_slice(&0x1000u32.to_le_bytes());
                pe.extend_from_slice(&0x2800u32.to_le_bytes()); // VA 0x2800..0x3800 (OVERLAPS 0x2000..0x3000)
                pe.extend_from_slice(&0x1000u32.to_le_bytes());
                pe.extend_from_slice(&0x2000u32.to_le_bytes()); // Raw 0x2000 (no raw overlap)
                pe.extend_from_slice(&[0u8; 12]);
                pe.extend_from_slice(&0xC0000040u32.to_le_bytes());
            }

            // Pad up to raw_offset (0x400)
            pe.resize(raw_offset as usize, 0);

            // --- Resource Tree Construction inside .rsrc raw data ---
            let rsrc_start = pe.len();

            // Offsets relative to resource root:
            // Level 1: at offset 0
            // Level 2 (Name): at offset 0x30
            // Level 3 (Lang): at offset 0x60
            // Data Entry: at offset 0x90
            // VS_VERSIONINFO payload: at offset 0x100 (RVA = 0x2000 + 0x100 = 0x2100)

            // --- Level 1 Directory (Type) ---
            let type_id = self.custom_type_id.unwrap_or(RT_VERSION);
            let named1_count = if self.named_type_entry { 1u16 } else { 0u16 };
            let id1_count = if self.extra_type_entry { 2u16 } else { 1u16 };

            pe.extend_from_slice(&[0u8; 12]); // Characteristics, timestamps, versions
            pe.extend_from_slice(&named1_count.to_le_bytes());
            pe.extend_from_slice(&id1_count.to_le_bytes());

            if self.named_type_entry {
                pe.extend_from_slice(&(0x8000_0050u32).to_le_bytes()); // Named string offset
                pe.extend_from_slice(&(0x8000_0030u32).to_le_bytes()); // Subdirectory offset
            }
            // ID entry for RT_VERSION -> points to Level 2 (offset 0x30 | 0x80000000)
            pe.extend_from_slice(&type_id.to_le_bytes());
            pe.extend_from_slice(&(0x8000_0030u32).to_le_bytes());

            if self.extra_type_entry {
                // Duplicate RT_VERSION entry
                pe.extend_from_slice(&type_id.to_le_bytes());
                pe.extend_from_slice(&(0x8000_0030u32).to_le_bytes());
            }

            // Pad to Level 2 offset (0x30)
            pe.resize(rsrc_start + 0x30, 0);

            // --- Level 2 Directory (Name) ---
            let name_id = self.custom_name_id.unwrap_or(VERSION_NAME_ID);
            let named2_count = if self.named_name_entry { 1u16 } else { 0u16 };
            let id2_count = if self.extra_name_entry { 2u16 } else { 1u16 };

            pe.extend_from_slice(&[0u8; 12]);
            pe.extend_from_slice(&named2_count.to_le_bytes());
            pe.extend_from_slice(&id2_count.to_le_bytes());

            if self.named_name_entry {
                pe.extend_from_slice(&(0x8000_0050u32).to_le_bytes());
                pe.extend_from_slice(&(0x8000_0060u32).to_le_bytes());
            }
            pe.extend_from_slice(&name_id.to_le_bytes());
            pe.extend_from_slice(&(0x8000_0060u32).to_le_bytes()); // Level 3 at 0x60

            if self.extra_name_entry {
                pe.extend_from_slice(&(name_id + 1).to_le_bytes());
                pe.extend_from_slice(&(0x8000_0060u32).to_le_bytes());
            }

            // Pad to Level 3 offset (0x60)
            pe.resize(rsrc_start + 0x60, 0);

            // --- Level 3 Directory (Language) ---
            let lang_id = self.custom_lang_id.unwrap_or(0x0409);
            let named3_count = if self.named_lang_entry { 1u16 } else { 0u16 };
            let id3_count = if self.extra_lang_entry { 2u16 } else { 1u16 };

            pe.extend_from_slice(&[0u8; 12]);
            pe.extend_from_slice(&named3_count.to_le_bytes());
            pe.extend_from_slice(&id3_count.to_le_bytes());

            if self.named_lang_entry {
                pe.extend_from_slice(&(0x8000_0050u32).to_le_bytes());
                pe.extend_from_slice(&0x0000_0090u32.to_le_bytes()); // Leaf data at 0x90
            }
            pe.extend_from_slice(&lang_id.to_le_bytes());
            pe.extend_from_slice(&0x0000_0090u32.to_le_bytes()); // Leaf data at 0x90

            if self.extra_lang_entry {
                pe.extend_from_slice(&(lang_id + 1).to_le_bytes());
                pe.extend_from_slice(&0x0000_0090u32.to_le_bytes());
            }

            // Pad to Data Entry offset (0x90)
            pe.resize(rsrc_start + 0x90, 0);

            // --- IMAGE_RESOURCE_DATA_ENTRY (16 bytes) ---
            let vs_rva = 0x2100u32;
            let vs_size = 92u32;
            pe.extend_from_slice(&vs_rva.to_le_bytes()); // OffsetToData
            pe.extend_from_slice(&vs_size.to_le_bytes()); // Size
            pe.extend_from_slice(&0u32.to_le_bytes()); // CodePage
            pe.extend_from_slice(&0u32.to_le_bytes()); // Reserved

            // Pad to VS_VERSIONINFO offset (0x100 from rsrc root, RVA 0x2100)
            pe.resize(rsrc_start + 0x100, 0);

            // --- VS_VERSIONINFO structure ---
            let w_len = self.corrupt_w_length.unwrap_or(92);
            let w_val_len = self.corrupt_w_value_length.unwrap_or(52);
            pe.extend_from_slice(&w_len.to_le_bytes());
            pe.extend_from_slice(&w_val_len.to_le_bytes());
            pe.extend_from_slice(&self.w_type.to_le_bytes()); // wType

            if let Some(key) = self.custom_key {
                pe.extend_from_slice(&key);
            } else {
                pe.extend_from_slice(&VS_VERSION_INFO_KEY);
            }

            // 2-byte alignment padding (offset 38 -> 40)
            pe.extend_from_slice(&self.padding_bytes);

            // --- VS_FIXEDFILEINFO (52 bytes) ---
            let sig = self.custom_signature.unwrap_or(VS_FFI_SIGNATURE);
            pe.extend_from_slice(&sig.to_le_bytes()); // dwSignature
            pe.extend_from_slice(&0x00010000u32.to_le_bytes()); // dwStrucVersion
            pe.extend_from_slice(&0u32.to_le_bytes()); // dwFileVersionMS
            pe.extend_from_slice(&0u32.to_le_bytes()); // dwFileVersionLS

            let prod_ms = ((self.major as u32) << 16) | (self.minor as u32);
            let prod_ls = ((self.patch as u32) << 16) | (self.build as u32);
            pe.extend_from_slice(&prod_ms.to_le_bytes()); // dwProductVersionMS
            pe.extend_from_slice(&prod_ls.to_le_bytes()); // dwProductVersionLS

            pe.extend_from_slice(&0u32.to_le_bytes()); // dwFileFlagsMask
            pe.extend_from_slice(&0u32.to_le_bytes()); // dwFileFlags
            pe.extend_from_slice(&0x00040004u32.to_le_bytes()); // dwFileOS
            pe.extend_from_slice(&1u32.to_le_bytes()); // dwFileType
            pe.extend_from_slice(&0u32.to_le_bytes()); // dwFileSubtype
            pe.extend_from_slice(&0u32.to_le_bytes()); // dwFileDateMS
            pe.extend_from_slice(&0u32.to_le_bytes()); // dwFileDateLS

            // Pad out total section size to 0x1000 bytes
            pe.resize(rsrc_start + 0x1000, 0);

            if self.overlapping_raw_sections || self.overlapping_va_sections {
                // Ensure file contains space for section 2 data
                pe.resize(pe.len() + 0x2000, 0);
            }

            if self.truncate_bytes > 0 && self.truncate_bytes < pe.len() {
                pe.truncate(pe.len() - self.truncate_bytes);
            }

            pe
        }
    }

    #[test]
    fn test_valid_pe32_plus_version() {
        let pe_bytes = SyntheticPeBuilder::new_pe64(1, 2, 3, 0).build_bytes();
        let version = parse_product_version(&pe_bytes).expect("PE32+ parse should succeed");
        assert_eq!(version, semver::Version::new(1, 2, 3));
    }

    #[test]
    fn test_valid_pe32_version() {
        let pe_bytes = SyntheticPeBuilder::new_pe32(2, 4, 6, 0).build_bytes();
        let version = parse_product_version(&pe_bytes).expect("PE32 parse should succeed");
        assert_eq!(version, semver::Version::new(2, 4, 6));
    }

    #[test]
    fn test_nonzero_build_component_fails() {
        let pe_bytes = SyntheticPeBuilder::new_pe64(1, 2, 3, 1).build_bytes();
        let err = parse_product_version(&pe_bytes).unwrap_err();
        assert_eq!(err, FatalErrorCode::PayloadAppVersionUnsupported);
    }

    #[test]
    fn test_machine_magic_mismatch_and_unsupported() {
        // x64 machine with PE32 (32-bit) magic -> reject
        let mut b1 = SyntheticPeBuilder::new_pe64(1, 0, 0, 0);
        b1.magic = Some(PE32_MAGIC);
        assert_eq!(
            parse_product_version(&b1.build_bytes()).unwrap_err(),
            FatalErrorCode::PayloadAppVersionUnsupported
        );

        // x86 machine with PE32+ (64-bit) magic -> reject
        let mut b2 = SyntheticPeBuilder::new_pe32(1, 0, 0, 0);
        b2.magic = Some(PE32_PLUS_MAGIC);
        assert_eq!(
            parse_product_version(&b2.build_bytes()).unwrap_err(),
            FatalErrorCode::PayloadAppVersionUnsupported
        );

        // Unsupported machine (e.g. ARM64 0xAA64) -> reject
        let mut b3 = SyntheticPeBuilder::new_pe64(1, 0, 0, 0);
        b3.machine = Some(0xAA64);
        assert_eq!(
            parse_product_version(&b3.build_bytes()).unwrap_err(),
            FatalErrorCode::PayloadAppVersionUnsupported
        );

        // Unsupported magic (e.g. ROM 0x0107) -> reject
        let mut b4 = SyntheticPeBuilder::new_pe64(1, 0, 0, 0);
        b4.magic = Some(0x0107);
        assert_eq!(
            parse_product_version(&b4.build_bytes()).unwrap_err(),
            FatalErrorCode::PayloadAppVersionUnsupported
        );
    }

    #[test]
    fn test_overlapping_raw_sections_fails() {
        let mut b = SyntheticPeBuilder::new_pe64(1, 0, 0, 0);
        b.overlapping_raw_sections = true;
        let err = parse_product_version(&b.build_bytes()).unwrap_err();
        assert_eq!(err, FatalErrorCode::PayloadAppVersionUnsupported);
    }

    #[test]
    fn test_overlapping_va_sections_fails() {
        let mut b = SyntheticPeBuilder::new_pe64(1, 0, 0, 0);
        b.overlapping_va_sections = true;
        let err = parse_product_version(&b.build_bytes()).unwrap_err();
        assert_eq!(err, FatalErrorCode::PayloadAppVersionUnsupported);
    }

    #[test]
    fn test_zero_raw_section_size_fails() {
        let mut b = SyntheticPeBuilder::new_pe64(1, 0, 0, 0);
        b.zero_section_raw_size = true;
        let err = parse_product_version(&b.build_bytes()).unwrap_err();
        assert_eq!(err, FatalErrorCode::PayloadAppVersionUnsupported);
    }

    #[test]
    fn test_zero_virtual_address_fails() {
        let mut b = SyntheticPeBuilder::new_pe64(1, 0, 0, 0);
        b.zero_section_va = true;
        let err = parse_product_version(&b.build_bytes()).unwrap_err();
        assert_eq!(err, FatalErrorCode::PayloadAppVersionUnsupported);
    }

    #[test]
    fn test_w_type_nonzero_fails() {
        let mut b = SyntheticPeBuilder::new_pe64(1, 0, 0, 0);
        b.w_type = 1; // 1 = text data (invalid for root VS_VERSIONINFO)
        let err = parse_product_version(&b.build_bytes()).unwrap_err();
        assert_eq!(err, FatalErrorCode::PayloadAppVersionUnsupported);
    }

    #[test]
    fn test_w_value_length_undersized_fails() {
        let mut b = SyntheticPeBuilder::new_pe64(1, 0, 0, 0);
        b.corrupt_w_value_length = Some(50); // Less than 52
        let err = parse_product_version(&b.build_bytes()).unwrap_err();
        assert_eq!(err, FatalErrorCode::PayloadAppVersionUnsupported);
    }

    #[test]
    fn test_w_value_length_oversized_fails() {
        let mut b = SyntheticPeBuilder::new_pe64(1, 0, 0, 0);
        b.corrupt_w_value_length = Some(54); // Greater than 52
        let err = parse_product_version(&b.build_bytes()).unwrap_err();
        assert_eq!(err, FatalErrorCode::PayloadAppVersionUnsupported);
    }

    #[test]
    fn test_nonzero_alignment_padding_fails() {
        let mut b = SyntheticPeBuilder::new_pe64(1, 0, 0, 0);
        b.padding_bytes = [1, 0];
        let err = parse_product_version(&b.build_bytes()).unwrap_err();
        assert_eq!(err, FatalErrorCode::PayloadAppVersionUnsupported);

        let mut b2 = SyntheticPeBuilder::new_pe64(1, 0, 0, 0);
        b2.padding_bytes = [0, 0xFF];
        let err2 = parse_product_version(&b2.build_bytes()).unwrap_err();
        assert_eq!(err2, FatalErrorCode::PayloadAppVersionUnsupported);
    }

    #[test]
    fn test_missing_rt_version_type() {
        let mut builder = SyntheticPeBuilder::new_pe64(1, 2, 3, 0);
        builder.custom_type_id = Some(24); // Manifest type instead of RT_VERSION (16)
        let pe_bytes = builder.build_bytes();
        let err = parse_product_version(&pe_bytes).unwrap_err();
        assert_eq!(err, FatalErrorCode::PayloadAppVersionUnsupported);
    }

    #[test]
    fn test_duplicate_rt_version_type_fails() {
        let mut builder = SyntheticPeBuilder::new_pe64(1, 2, 3, 0);
        builder.extra_type_entry = true;
        let pe_bytes = builder.build_bytes();
        let err = parse_product_version(&pe_bytes).unwrap_err();
        assert_eq!(err, FatalErrorCode::PayloadAppVersionUnsupported);
    }

    #[test]
    fn test_named_type_entry_with_rt_version() {
        let mut builder = SyntheticPeBuilder::new_pe64(1, 2, 3, 0);
        builder.named_type_entry = true;
        let pe_bytes = builder.build_bytes();
        // Named entry at type level alongside ID entry for RT_VERSION should succeed
        let version = parse_product_version(&pe_bytes);
        assert_eq!(version.unwrap(), semver::Version::new(1, 2, 3));
    }

    #[test]
    fn test_named_name_entry_fails() {
        let mut builder = SyntheticPeBuilder::new_pe64(1, 2, 3, 0);
        builder.named_name_entry = true;
        let pe_bytes = builder.build_bytes();
        let err = parse_product_version(&pe_bytes).unwrap_err();
        assert_eq!(err, FatalErrorCode::PayloadAppVersionUnsupported);
    }

    #[test]
    fn test_multiple_name_entries_fails() {
        let mut builder = SyntheticPeBuilder::new_pe64(1, 2, 3, 0);
        builder.extra_name_entry = true;
        let pe_bytes = builder.build_bytes();
        let err = parse_product_version(&pe_bytes).unwrap_err();
        assert_eq!(err, FatalErrorCode::PayloadAppVersionUnsupported);
    }

    #[test]
    fn test_wrong_name_id_fails() {
        let mut builder = SyntheticPeBuilder::new_pe64(1, 2, 3, 0);
        builder.custom_name_id = Some(2); // ID 2 instead of canonical ID 1
        let pe_bytes = builder.build_bytes();
        let err = parse_product_version(&pe_bytes).unwrap_err();
        assert_eq!(err, FatalErrorCode::PayloadAppVersionUnsupported);
    }

    #[test]
    fn test_named_language_entry_fails() {
        let mut builder = SyntheticPeBuilder::new_pe64(1, 2, 3, 0);
        builder.named_lang_entry = true;
        let pe_bytes = builder.build_bytes();
        let err = parse_product_version(&pe_bytes).unwrap_err();
        assert_eq!(err, FatalErrorCode::PayloadAppVersionUnsupported);
    }

    #[test]
    fn test_multiple_language_entries_fails() {
        let mut builder = SyntheticPeBuilder::new_pe64(1, 2, 3, 0);
        builder.extra_lang_entry = true;
        let pe_bytes = builder.build_bytes();
        let err = parse_product_version(&pe_bytes).unwrap_err();
        assert_eq!(err, FatalErrorCode::PayloadAppVersionUnsupported);
    }

    #[test]
    fn test_corrupt_signature_fails() {
        let mut builder = SyntheticPeBuilder::new_pe64(1, 2, 3, 0);
        builder.custom_signature = Some(0xDEADBEEF);
        let pe_bytes = builder.build_bytes();
        let err = parse_product_version(&pe_bytes).unwrap_err();
        assert_eq!(err, FatalErrorCode::PayloadAppVersionUnsupported);
    }

    #[test]
    fn test_corrupt_key_fails() {
        let mut builder = SyntheticPeBuilder::new_pe64(1, 2, 3, 0);
        let mut bad_key = [0u8; 32];
        bad_key[..6].copy_from_slice(b"BADKEY");
        builder.custom_key = Some(bad_key);
        let pe_bytes = builder.build_bytes();
        let err = parse_product_version(&pe_bytes).unwrap_err();
        assert_eq!(err, FatalErrorCode::PayloadAppVersionUnsupported);
    }

    #[test]
    fn test_corrupt_w_length_fails() {
        let mut builder = SyntheticPeBuilder::new_pe64(1, 2, 3, 0);
        builder.corrupt_w_length = Some(40); // Too small (< 92)
        let pe_bytes = builder.build_bytes();
        let err = parse_product_version(&pe_bytes).unwrap_err();
        assert_eq!(err, FatalErrorCode::PayloadAppVersionUnsupported);

        let mut builder2 = SyntheticPeBuilder::new_pe64(1, 2, 3, 0);
        builder2.corrupt_w_length = Some(500); // Exceeds raw data size (92)
        let pe_bytes2 = builder2.build_bytes();
        let err2 = parse_product_version(&pe_bytes2).unwrap_err();
        assert_eq!(err2, FatalErrorCode::PayloadAppVersionUnsupported);
    }

    #[test]
    fn test_corrupt_section_bounds_fails() {
        let mut builder = SyntheticPeBuilder::new_pe64(1, 2, 3, 0);
        builder.corrupt_section_bounds = true;
        let pe_bytes = builder.build_bytes();
        let err = parse_product_version(&pe_bytes).unwrap_err();
        assert_eq!(err, FatalErrorCode::PayloadAppVersionUnsupported);
    }

    #[test]
    fn test_truncated_pe_bytes_fails() {
        let mut builder = SyntheticPeBuilder::new_pe64(1, 2, 3, 0);
        builder.truncate_bytes = 0x800;
        let pe_bytes = builder.build_bytes();
        let err = parse_product_version(&pe_bytes).unwrap_err();
        assert_eq!(err, FatalErrorCode::PayloadAppVersionUnsupported);
    }

    #[test]
    fn test_empty_or_too_small_buffer_fails() {
        assert_eq!(
            parse_product_version(&[]).unwrap_err(),
            FatalErrorCode::PayloadAppVersionUnsupported
        );
        assert_eq!(
            parse_product_version(&[0u8; 32]).unwrap_err(),
            FatalErrorCode::PayloadAppVersionUnsupported
        );
    }

    #[test]
    fn test_bad_dos_magic_fails() {
        let mut pe_bytes = SyntheticPeBuilder::new_pe64(1, 2, 3, 0).build_bytes();
        pe_bytes[0] = b'Z';
        pe_bytes[1] = b'M';
        let err = parse_product_version(&pe_bytes).unwrap_err();
        assert_eq!(err, FatalErrorCode::PayloadAppVersionUnsupported);
    }

    #[test]
    fn test_bad_pe_signature_fails() {
        let mut pe_bytes = SyntheticPeBuilder::new_pe64(1, 2, 3, 0).build_bytes();
        pe_bytes[64] = b'N';
        pe_bytes[65] = b'E';
        let err = parse_product_version(&pe_bytes).unwrap_err();
        assert_eq!(err, FatalErrorCode::PayloadAppVersionUnsupported);
    }

    #[test]
    fn test_overflow_and_negative_e_lfanew() {
        let mut pe_bytes = SyntheticPeBuilder::new_pe64(1, 2, 3, 0).build_bytes();
        pe_bytes[0x3C..0x40].copy_from_slice(&(-1i32).to_le_bytes());
        let err = parse_product_version(&pe_bytes).unwrap_err();
        assert_eq!(err, FatalErrorCode::PayloadAppVersionUnsupported);

        pe_bytes[0x3C..0x40].copy_from_slice(&0x20u32.to_le_bytes()); // Less than 64
        let err = parse_product_version(&pe_bytes).unwrap_err();
        assert_eq!(err, FatalErrorCode::PayloadAppVersionUnsupported);
    }
}
