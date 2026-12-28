// Both rendering and mouse hit testing consume these same rectangles (DIPs).
// Keep both pages usable even in the 552 x 310 minimum viewer.
constexpr int ColumnWidth = 392, PanelTop = 56;
constexpr int AutoProfile = Profile + 4, FullHD = 330, Original = 331, Fps15 = 332, Fps30 = 333,
              Fps60 = 334, ResetVideo = 335, ResetDisplay = 336, VideoTab = 337, DisplayTab = 338;
constexpr int rates[] = {15, 30, 60};
bool independentRates = false;
int targetFps = 30, targetMbps = 16;

bool sideBySide = false, shortPanel = false, displayPage = false;
bool settingsPanel() { return menu == Preset; }
int popupWidth() { return settingsPanel() ? ColumnWidth * (sideBySide ? 2 : 1) : 222; }
int panelHeight() { return shortPanel ? 196 : 224; }
int rowY(int row) { return PanelTop + (shortPanel ? 38 + row * 33 : 45 + row * 39); }
int rowHeight() { return shortPanel ? 29 : 33; }
struct Choice {
    int id, x, y, width, height;
    std::wstring text;
    bool active, enabled;
};
int visibleRate() {
    if (!videoModes || (!independentRates && preferences.quality == 0))
        return preferences.quality == 0 ? 15 : 30;
    int requested = preferences.frameRate;
    if (!independentRates && requested == 15)
        requested = 30;
    return view ? requested : std::min(requested, 30);
}
template <typename Callback> void visitColumns(Callback visit) {
    if (sideBySide || !displayPage)
        visit(popupX, true);
    if (sideBySide || displayPage)
        visit(popupX + (sideBySide ? ColumnWidth : 0), false);
}
template <typename Callback> void visitSettings(Callback visit) {
    if (!sideBySide) {
        visit(Choice{VideoTab, popupX + 14, PanelTop + 6, 90, rowHeight(), L"远端传输", !displayPage,
                     true});
        visit(Choice{DisplayTab, popupX + 108, PanelTop + 6, 90, rowHeight(), L"本地显示", displayPage,
                     true});
    }
    visitColumns([&](int x, bool video) {
        visit(Choice{video ? ResetVideo : ResetDisplay, x + ColumnWidth - 109, PanelTop + 6, 95,
                     rowHeight(), video ? L"恢复推荐" : L"恢复默认", false, true});
        const int left = x + 74, width = ColumnWidth - 90;
        auto row = [&](int index, int count, int at, int id, const std::wstring &label, bool active,
                       bool enabled = true) {
            int start = at * (width + 4) / count, end = (at + 1) * (width + 4) / count - 4;
            visit(
                Choice{id, left + start, rowY(index), end - start, rowHeight(), label, active, enabled});
        };
        if (video) {
            const bool native = view && videoModes && preferences.nativeVideo;
            row(0, 2, 0, FullHD, L"1080p", !native, view && videoModes);
            row(0, 2, 1, Original, L"原画 · 最高 4K", native, view && videoModes);
            for (int i = 0; i < 3; ++i) {
                const bool available = independentRates
                                           ? (view || i != 2)
                                           : (videoModes && view && preferences.quality != 0 && i != 0);
                row(1, 3, i, Fps15 + i, std::to_wstring(rates[i]) + L" fps", visibleRate() == rates[i],
                    available);
            }
            row(2, 5, 0, AutoProfile, L"自动", preferences.quality == 4);
            for (int i = 0; i != 4; ++i)
                row(2, 5, i + 1, Profile + i, names[i], preferences.quality == i);
        } else {
            row(0, 2, 0, FitView, L"适应窗口", zoomPermille == 0);
            row(0, 2, 1, NativeView, L"原始比例  1:1", zoomPermille == 1000);
            row(1, 3, 0, Smaller, L"−", false, zoomPermille != 100);
            row(1, 3, 2, Larger, L"＋", false, zoomPermille != 4000);
            for (int i = 0; i < 4; ++i)
                row(2, 4, i, SharpLevel + i, sharpNames[i], (pixelPerfect() ? 0 : sharpness) == i,
                    !pixelPerfect());
        }
    });
}
int settingsHit(int x, int y) {
    int result = 0;
    visitSettings([&](const Choice &item) {
        if (item.enabled && x >= item.x && x < item.x + item.width && y >= item.y &&
            y < item.y + item.height)
            result = item.id;
    });
    return result;
}
std::wstring scaleText() {
    if (!zoomPermille && (shownWidth <= 0 || layoutWidth <= 0))
        return L"适应";
    int percent = zoomPermille ? (zoomPermille + 5) / 10 : MulDiv(shownWidth, 100, layoutWidth);
    return std::to_wstring(percent) + L"%";
}
void drawColumn(Graphics &g, int x, bool video) {
    if (sideBySide)
        label(g, video ? L"远端传输" : L"本地显示", x + 16, PanelTop + 6, 180, rowHeight(), Light, 16,
              true);
    auto heading = [&](int row, const wchar_t *s) {
        label(g, s, x + 16, rowY(row), 58, rowHeight(), Light, 13, true);
    };
    heading(0, video ? L"分辨率" : L"比例");
    heading(1, video ? L"帧率" : L"缩放");
    heading(2, video ? L"画质" : L"锐化");
    Pen divider{Color(Line)};
    int line = rowY(3) + 3;
    g.DrawLine(&divider, x + 16, line, x + ColumnWidth - 16, line);
    std::wstring primary, detail;
    if (video) {
        if (switchingDesktop || !viewReady || !allow) {
            primary = L"正在更新画面…";
        } else if (!videoModes) {
            primary = L"旧版设备仅支持默认分辨率和帧率";
        } else if (!view) {
            primary = L"双屏并排 · 单侧最高 1080p，最高 30 fps";
        } else if (!independentRates) {
            primary = preferences.quality == 0 ? L"旧版设备的流畅档固定为 15 fps"
                                               : std::wstring(L"旧版设备 · ") + names[quality] + L" · " +
                                                     std::to_wstring(targetMbps) + L" Mbps";
        } else {
            primary = preferences.quality == 4 ? L"自动推荐  " : L"传输目标  ";
            const int expected = preferences.quality == 4
                                     ? (layoutWidth * layoutHeight > 1920 * 1080 ? 3 : 2)
                                     : preferences.quality;
            if (expected != quality || targetFps != visibleRate())
                primary = L"协商结果  ";
            primary += std::wstring(names[quality]) + L" · " + std::to_wstring(targetFps) + L" fps · " +
                       std::to_wstring(targetMbps) + L" Mbps";
        }
        if (viewReady && allow) {
            detail = L"实际  " + std::to_wstring(layoutWidth) + L" × " + std::to_wstring(layoutHeight) +
                     L" · " + std::to_wstring(fps) + L" fps";
            wchar_t rate[36]{};
            swprintf_s(rate, L" · %.1f Mbps", bitrate / 1000.0);
            detail += rate;
        } else
            detail = L"根据网络和设备性能调整实际帧率";
    } else {
        label(g, scaleText(), x + 174, rowY(1), 102, rowHeight(), Light, 14, true, true);
        primary = pixelPerfect() ? L"当前为 1:1，锐化已暂停" : L"仅影响本机显示，不改变传输画质";
        detail = L"Ctrl + 0  适应窗口     Ctrl + 1  原始比例";
    }
    label(g, primary, x + 16, line + 4, ColumnWidth - 32, 22, Light, 12, true);
    label(g, detail, x + 16, line + 26, ColumnWidth - 32, 22, Muted, 12);
}
void drawSettings(Graphics &g) {
    constexpr DWORD choiceBg = 0xff253143, inactive = 0xff8795a8;
    if (sideBySide) {
        Pen divider{Color(Line)};
        g.DrawLine(&divider, popupX + ColumnWidth, PanelTop + 14, popupX + ColumnWidth,
                   PanelTop + panelHeight() - 14);
    }
    visitColumns([&](int x, bool video) { drawColumn(g, x, video); });
    visitSettings([&](const Choice &item) {
        const bool hot = hover == item.id && item.enabled;
        if (item.id == ResetVideo || item.id == ResetDisplay) {
            if (hot)
                roundRect(g, Hover, item.x, item.y, item.width, item.height, 7);
            Pen undo(Color(accent), 1.5f);
            int x = item.x + 14, y = item.y + item.height / 2;
            g.DrawArc(&undo, x - 6, y - 6, 12, 12, 210, 285);
            g.DrawLine(&undo, x - 6, y - 7, x - 6, y - 2);
            g.DrawLine(&undo, x - 6, y - 2, x - 1, y - 2);
            label(g, item.text, item.x + 26, item.y, item.width - 26, item.height, accent);
            return;
        }
        const auto bg = item.active ? (item.enabled ? accent : Line) : (hot ? Hover : choiceBg);
        const auto textColor = !item.enabled ? inactive : item.active ? Bar : Light;
        roundRect(g, bg, item.x, item.y, item.width, item.height, 7);
        label(g, item.text, item.x, item.y, item.width, item.height, textColor,
              item.id == Smaller || item.id == Larger ? 18 : 13, item.active, true);
    });
}
