/* SPDX-License-Identifier: Apache-2.0 */

/*
 * Replace the anonymous struct from __DECLARE_FLEX_ARRAY with a
 * zero-length array so bindgen emits the array as a direct field.
 *
 * Include linux/stddef.h first. Its include guard keeps a later
 * include from restoring the original macro.
 */
#include <linux/stddef.h>

#undef __DECLARE_FLEX_ARRAY
#define __DECLARE_FLEX_ARRAY(T, member) T member[0]
