// The packaged Poppler CLI uses a compile-time data directory. Resolve the CJK
// character maps relative to this executable whenever the app is moved.
#include <GlobalParams.h>
#include <PDFDoc.h>
#include <TextOutputDev.h>
#include <goo/GooString.h>
#include <mach-o/dyld.h>
#include <charconv>
#include <cstdio>
#include <filesystem>
#include <string_view>
#include <vector>

static bool page_number(std::string_view value, int &page) {
    const auto result = std::from_chars(value.data(), value.data() + value.size(), page);
    return result.ec == std::errc{} && result.ptr == value.data() + value.size() && page > 0;
}

int main(int argc, char **argv) {
    int first, last;
    if (argc != 4 || !page_number(argv[2], first) || !page_number(argv[3], last) || first > last) return 2;
    uint32_t size = 0;
    _NSGetExecutablePath(nullptr, &size);
    std::vector<char> buffer(size);
    if (_NSGetExecutablePath(buffer.data(), &size)) return 1;
    std::error_code error;
    const auto exe = std::filesystem::canonical(buffer.data(), error);
    const auto data = exe.parent_path().parent_path() / "Resources/share/poppler";
    if (error || !std::filesystem::is_directory(data / "cMap", error)) return 1;
    globalParams = std::make_unique<GlobalParams>(data.string());
    globalParams->setTextEncoding("UTF-8");
    PDFDoc doc(std::make_unique<GooString>(argv[1]));
    if (!doc.isOk() || !doc.okToCopy() || last > doc.getNumPages()) return 1;
    TextOutputDev text([](void *, const char *bytes, int len) { std::fwrite(bytes, 1, len, stdout); },
                       stdout, false, 0, false);
    doc.displayPages(&text, first, last, 72, 72, 0, false, true, false);
    return std::ferror(stdout) ? 1 : 0;
}
