#pragma once

#include <cstdio>
#include <string>

struct Checks {
    int failed = 0;

    bool expect(bool passed, const std::string& what) {
        std::printf("%s  %s\n", passed ? "PASS" : "FAIL", what.c_str());
        std::fflush(stdout);
        if (!passed) ++failed;
        return passed;
    }
};

void check_roundtrip(Checks& checks, const char* utf8_path);
