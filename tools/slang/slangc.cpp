// The Slang compiler as a program: what its library makes of the same arguments `slangc` has, one file at a time.
// scripts/slang.py builds and calls it. With `-list-entries` as the first argument nothing is written: the shaders of the file
// are told, a line for each with its stage (as Slang counts them) and its name. With `-used <file>` first, the names of all files
// that were read are written there.
#include "slang.h"
#include <cstdio>
#include <cstring>

int main(int n, char** args) {
    bool list = n > 1 && !std::strcmp(args[1], "-list-entries");
    const char* used = n > 2 && !std::strcmp(args[1], "-used") ? args[2] : nullptr;
    int skip = list ? 2 : used ? 3 : 1;
    if (n == 2 && !std::strcmp(args[1], "-version")) { std::puts(spGetBuildTagString()); return 0; }
    SlangSession* session = spCreateSession(nullptr);
    if (!session) { std::fputs("Slang does not start\n", stderr); return 2; }
    SlangCompileRequest* request = spCreateCompileRequest(session);
    if (list) spSetCompileFlags(request, SLANG_COMPILE_FLAG_NO_CODEGEN);
    else request->setCommandLineCompilerMode();
    spSetDiagnosticCallback(request, [](char const* text, void*) { std::fputs(text, stderr); }, nullptr);
    bool good = SLANG_SUCCEEDED(spProcessCommandLineArguments(request, args + skip, n - skip)) && SLANG_SUCCEEDED(spCompile(request));
    if (good && list) {
        auto* program = slang::ProgramLayout::get(request);
        for (unsigned i = 0; program && i < program->getEntryPointCount(); i++) {
            auto* entry = program->getEntryPointByIndex(i);
            std::printf("%d %s\n", int(entry->getStage()), entry->getName());
        }
    }
    if (good && used) {
        std::FILE* to = std::fopen(used, "w");
        good = to;
        for (int i = 0; to && i < spGetDependencyFileCount(request); i++) std::fprintf(to, "%s\n", spGetDependencyFilePath(request, i));
        if (to) good = !std::fclose(to);
    }
    spDestroyCompileRequest(request);
    spDestroySession(session);
    return good ? 0 : 1;
}
