#pragma once

#include <cstddef>

namespace patchtray {

// Spawns a native top-level Win32 window that is OWNED by `parent_hwnd`
// (ownership, not child-parenting: the window floats above the owner, minimizes
// and closes with it, but remains an independent top-level window with its own
// message pump on a dedicated thread). Returns true if the spawn was dispatched.
//
// This lives in its own translation unit so the raw <windows.h> include never
// mixes with JUCE headers (avoiding macro clashes such as min/max).
bool spawn_owned_test_window(std::size_t parent_hwnd);

}  // namespace patchtray
