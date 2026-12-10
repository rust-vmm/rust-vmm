/*
Copyright (C) 2001-present by Serge Lamikhov-Center

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in
all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
THE SOFTWARE.
*/


#include <elfio/elfio.hpp>

using namespace ELFIO;

// Writes a minimal PVH kernel image with a single loadable segment at
// 0x200000 and a note segment holding XEN_ELFNOTE_PHYS32_ENTRY (0x12) and
// XEN_ELFNOTE_PHYS32_RELOC (0x13) with the given descriptor.
static void write_image( const char*          file_name,
                         const unsigned char* reloc_desc,
                         Elf_Word             reloc_desc_size )
{
    elfio writer;

    // You can't proceed without this function call!
    writer.create( ELFCLASS64, ELFDATA2LSB );

    writer.set_os_abi( ELFOSABI_LINUX );
    writer.set_type( ET_EXEC );
    writer.set_machine( EM_X86_64 );

    // Create a .text section with 0x100 bytes of `hlt`.
    section* text_sec = writer.sections.add( ".text" );
    text_sec->set_type( SHT_PROGBITS );
    text_sec->set_flags( SHF_ALLOC | SHF_EXECINSTR );
    text_sec->set_addr_align( 0x10 );
    char text[0x100];
    for ( unsigned int i = 0; i < sizeof( text ); ++i ) {
        text[i] = '\xf4';
    }
    text_sec->set_data( text, sizeof( text ) );

    // Create a loadable segment and add the .text section to it.
    segment* load_seg = writer.segments.add();
    load_seg->set_type( PT_LOAD );
    load_seg->set_virtual_address( 0x200000 );
    load_seg->set_physical_address( 0x200000 );
    load_seg->set_flags( PF_X | PF_R );
    load_seg->set_align( 0x1000 );
    load_seg->add_section_index( text_sec->get_index(),
                                 text_sec->get_addr_align() );

    // Create a note segment.
    segment* note_seg = writer.segments.add();
    note_seg->set_type( PT_NOTE );
    note_seg->set_virtual_address( 0x200100 );
    note_seg->set_physical_address( 0x200100 );
    note_seg->set_flags( PF_R );
    note_seg->set_align( 0x4 );

    // Create a .note.Xen section, and add it to the note segment.
    section* xen_note_sec = writer.sections.add( ".note.Xen" );
    xen_note_sec->set_type( SHT_NOTE );
    xen_note_sec->set_addr_align( 0x4 );
    xen_note_sec->set_flags( SHF_ALLOC );
    note_section_accessor xen_note_writer( writer, xen_note_sec );

    // XEN_ELFNOTE_PHYS32_ENTRY: 32-bit PVH entry point at 0x200000.
    unsigned char entry_desc[8] = { 0x00, 0x00, 0x20, 0x00 };
    xen_note_writer.add_note( 0x12, "Xen", entry_desc, sizeof( entry_desc ) );

    // XEN_ELFNOTE_PHYS32_RELOC: optional alignment, min and max addresses.
    xen_note_writer.add_note( 0x13, "Xen", reloc_desc, reloc_desc_size );

    note_seg->add_section_index( xen_note_sec->get_index(),
                                 xen_note_sec->get_addr_align() );

    // Setup entry point. Usually, a linker sets this address on base of
    // ‘_start’ label.
    writer.set_entry( 0x200000 );

    // Create ELF file
    writer.save( file_name );
}

int main( void )
{
    // Alignment 0x200000, min address 0x200000, max address 0xffffff.
    unsigned char reloc_desc[12] = { 0x00, 0x00, 0x20, 0x00, 0x00, 0x00,
                                     0x20, 0x00, 0xff, 0xff, 0xff, 0x00 };
    write_image( "test_pvh_reloc.bin", reloc_desc, sizeof( reloc_desc ) );

    // Alignment only. The minimum and maximum addresses take their defaults.
    unsigned char reloc_align_desc[4] = { 0x00, 0x00, 0x40, 0x00 };
    write_image( "test_pvh_reloc_align_only.bin", reloc_align_desc,
                 sizeof( reloc_align_desc ) );

    // Empty descriptor. All values take their defaults, and the alignment
    // comes from the p_align of the loadable segment (0x1000).
    write_image( "test_pvh_reloc_empty.bin", reloc_desc, 0 );

    // Alignment that is not a power of two.
    unsigned char reloc_bad_align_desc[4] = { 0x00, 0x30, 0x00, 0x00 };
    write_image( "test_pvh_reloc_bad_align.bin", reloc_bad_align_desc,
                 sizeof( reloc_bad_align_desc ) );

    return 0;
}
