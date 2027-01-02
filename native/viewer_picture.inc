// Both rendering and mouse hit testing consume these same rectangles (DIPs).
// Keep both pages usable even in the 552 x 310 minimum viewer.
constexpr int ColumnWidth = 392, PanelTop = 56;
constexpr int AutoProfile = Profile + 4, FullHD = 330, Original = 331, Fps15 = 332, Fps30 = 333,
              Fps60 = 334, ResetVideo = 335, ResetDisplay = 336, VideoTab = 337, DisplayTab = 338,
              ZoomShortcuts = 339;
constexpr int rates[] = {15, 30, 60};
bool independentRates = false;
int targetFps = 30, targetMbps = 16;

bool sideBySide = false, shortPanel = false, displayPage = false;
bool settingsPanel() { return menu == Preset; }
int popupWidth();
int panelHeight();
int rowY(int row) { return PanelTop + (shortPanel ? 38 + row * 33 : 45 + row * 39); }
int rowHeight() { return shortPanel ? 29 : 33; }
struct Choice {
    int id, x, y, width, height;
    std::wstring text;
    bool active, enabled;
};
#include "viewer_virtual.inc"
int popupWidth() {
    return settingsPanel() ? ColumnWidth * (sideBySide && !virtualPanel.deadline ? 2 : 1) : 222;
}
int panelHeight() { return virtualPanel.deadline ? 148 : shortPanel ? 196 : 224; }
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
    if (virtualPanel.deadline) {
        visit(Choice{RestoreMode, popupX + 16, PanelTop + 96, 176, 34, L"恢复原设置", false, true});
        visit(Choice{KeepMode, popupX + 200, PanelTop + 96, 176, 34, L"保留更改", true, true});
        return;
    }
    if (virtualPanel.available()) {
        const bool left = sideBySide || !displayPage;
        visit(Choice{VideoTab, popupX + 10, PanelTop + 6, 78, rowHeight(), L"远端传输",
                     left && !virtualPanel.page, true});
        visit(Choice{VirtualTab, popupX + 92, PanelTop + 6, 92, rowHeight(), L"虚拟显示器",
                     left && virtualPanel.page, true});
        if (!sideBySide)
            visit(Choice{DisplayTab, popupX + 188, PanelTop + 6, 78, rowHeight(), L"本地显示",
                         displayPage, true});
    } else if (!sideBySide) {
        visit(Choice{VideoTab, popupX + 14, PanelTop + 6, 90, rowHeight(), L"远端传输", !displayPage,
                     true});
        visit(Choice{DisplayTab, popupX + 108, PanelTop + 6, 90, rowHeight(), L"本地显示", displayPage,
                     true});
    }
    visitColumns([&](int x, bool video) {
        if (video && virtualPanel.activePage()) {
            if (virtualPanel.editable())
                visit(Choice{VirtualReset, x + ColumnWidth - 109, PanelTop + 6, 95, rowHeight(), L"恢复默认",
                             false, true});
            int left = virtualPanel.confirming || virtualPanel.kind == VirtualPanel::Available ? 16 : 74;
            visitVirtual(visit, x + left, ColumnWidth - left - 16);
            return;
        }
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
            visit(Choice{ZoomShortcuts, x + 12, rowY(3) + 27, ColumnWidth - 24, 24,
                         L"本地缩放快捷键（Ctrl+0、Ctrl+1、Ctrl+滚轮）", preferences.zoomShortcuts != 0,
                         true});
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
    if (sideBySide && !(video && virtualPanel.available()))
        label(g, video ? L"远端传输" : L"本地显示", x + 16, PanelTop + 6, 180, rowHeight(), Light, 16,
              true);
    bool mode = video && virtualPanel.activePage();
    auto &v = virtualPanel;
    auto heading = [&](int row, const wchar_t *s) {
        label(g, s, x + 16, mode ? v.row(row) : rowY(row), 58,
              mode ? v.heightDip() : rowHeight(), Light, 13, true);
    };
    if (mode && v.confirming) {
        label(g, L"确定销毁虚拟屏 " + std::to_wstring(v.slot) + L"？", x + 16, v.row(0), 360, v.heightDip(), Light, 15, true);
        label(g, v.kind == v.Headless ? L"唯一屏幕销毁后将断开远控。多人连接时无法销毁。"
                                      : L"所有连接都会更新屏幕列表，窗口可能重新排列。",
              x + 16, v.row(1), 360, v.heightDip(), Muted, 13);
        return;
    }
    if (mode && v.slot)
        heading(-1, L"管理");
    if (mode && !v.editable()) {
        const bool create = v.kind == v.Available;
        if (create && !v.canCreate) {
            const int top = rowY(0), step = shortPanel ? 20 : 24;
            if (v.guide) {
                const wchar_t *lines[] = {L"1. 在远端 GitHub 最新发布页下载 Windows x64 安装包。",
                    L"2. 请被控电脑管理员核对驱动来源和证书后安装。",
                    L"3. 回到此处点击「重新检测」，无需断开连接。"};
                for (int i=0;i<3;++i)
                    label(g,lines[i],x+16,top+i*step,360,step,Light,12);
            } else {
                Pen pen(Color(accent),1.7f);
                g.DrawRectangle(&pen,x+18,top+6,21,14);
                g.DrawLine(&pen,x+28,top+20,x+28,top+24);
                g.DrawLine(&pen,x+22,top+24,x+34,top+24);
                label(g,L"未检测到虚拟显示驱动",x+48,top,328,step+5,Light,15,true);
                label(g,v.driverHint(),x+16,top+step+4,360,step,
                      v.driverNote==2 || v.driverNote==3 || v.driverNote==6 ? Red : Muted,12);
                label(g,L"virtual-display-rs   ·   GitHub 最新发布版   ·   Windows x64",
                      x+16,top+2*step+3,360,step,Light,12);
            }
            Pen divider{Color(Line)};
            g.DrawLine(&divider,x+16,rowY(3)+3,x+ColumnWidth-16,rowY(3)+3);
            return;
        }
        label(g, create ? L"添加一块虚拟扩展屏" : L"无屏输出正在为扩展屏提供画面", x + 16, v.row(0), 360,
              v.heightDip(), Light, 14, true);
        if (create)
            label(g, L"最多创建 3 块，可分别设置和销毁。", x + 16, rowY(1), 360, rowHeight(), Muted, 13);
        else
            heading(1, L"断开后");
        label(g, v.failed ? v.hint() : create ? L"默认在最后一个远控连接结束后自动销毁。"
                                              : L"先销毁其他扩展屏，再调整或销毁这块屏。",
              x + 16, rowY(3), 360, rowHeight(), v.failed ? Red : Muted, 12);
        return;
    }
    heading(0, mode ? L"预设" : video ? L"分辨率" : L"比例");
    heading(1, mode ? L"自定义" : video ? L"帧率" : L"缩放");
    heading(2, mode ? (v.paced ? L"采集上限" : L"刷新率") : video ? L"画质" : L"锐化");
    if (mode && (v.slot || v.kind == v.Headless))
        heading(3, L"断开后");
    Pen divider{Color(Line)};
    int line = mode ? v.footer() : rowY(3) + 3;
    g.DrawLine(&divider, x + 16, line, x + ColumnWidth - 16, line);
    std::wstring primary, detail;
    if (mode) {
        const auto title = v.slot ? L"屏幕 " + std::to_wstring(v.display) + L"   " : std::wstring(L"当前  ");
        label(g, title + virtualPanel.size(), x + 16, line + 3, 277, 21, Light, 12, true);
        label(g, virtualPanel.hint(), x + 16, line + 23, 277, 19,
              virtualPanel.failed || !virtualPanel.valid() ? Red : Muted, 12);
        return;
    }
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
    }
    label(g, primary, x + 16, line + 4, ColumnWidth - 32, 22, Light, 12, true);
    if (video)
        label(g, detail, x + 16, line + 26, ColumnWidth - 32, 22, Muted, 12);
}
void drawSettings(Graphics &g) {
    constexpr DWORD choiceBg = 0xff253143, inactive = 0xff8795a8;
    if (virtualPanel.deadline) {
        auto now = GetTickCount64();
        auto remaining = now < virtualPanel.deadline ? (virtualPanel.deadline - now + 999) / 1000 : 0;
        label(g, L"保留新的显示设置？", popupX + 16, PanelTop + 9, 356, 30, Light, 16, true);
        label(g, virtualPanel.size(), popupX + 16, PanelTop + 40, 356, 22, Light, 14);
        label(g, std::to_wstring(remaining) + L" 秒后自动恢复原设置", popupX + 16, PanelTop + 63, 356, 22,
              Muted, 13);
    } else if (sideBySide) {
        Pen divider{Color(Line)};
        g.DrawLine(&divider, popupX + ColumnWidth, PanelTop + 14, popupX + ColumnWidth,
                   PanelTop + panelHeight() - 14);
    }
    if (!virtualPanel.deadline)
        visitColumns([&](int x, bool video) { drawColumn(g, x, video); });
    visitSettings([&](const Choice &item) {
        const bool hot = hover == item.id && item.enabled;
        if (item.id == ZoomShortcuts) {
            if (hot)
                roundRect(g, Hover, item.x, item.y, item.width, item.height, 5);
            const int x = item.x + 4, y = item.y + 5;
            roundRect(g, item.active ? accent : Line, x, y, 14, 14, 3);
            if (item.active) {
                Pen tick(Color(Bar), 1.8f);
                g.DrawLine(&tick, x + 3, y + 7, x + 6, y + 10);
                g.DrawLine(&tick, x + 6, y + 10, x + 11, y + 4);
            }
            label(g, item.text, x + 20, item.y, item.width - 24, item.height, hot ? Light : Muted, 12);
            return;
        }
        if (item.id == DriverGuide || item.id == DriverCheck) {
            if (hot) roundRect(g, Hover, item.x, item.y, item.width, item.height, 7);
            label(g, item.text, item.x, item.y, item.width, item.height,
                  item.id==DriverCheck && item.enabled ? accent : Muted,13,false,true);
            return;
        }
        if (virtualPanel.available() &&
            (item.id == VirtualTab || item.id == VideoTab || item.id == DisplayTab)) {
            label(g, item.text, item.x, item.y, item.width, item.height,
                  item.active ? Light
                  : hot       ? accent
                              : Muted,
                  sideBySide ? 15 : 13, item.active, true);
            if (item.active)
                roundRect(g, accent, item.x + 8, item.y + item.height - 2, item.width - 16, 2, 1);
            return;
        }
        if (item.id == ResetVideo || item.id == ResetDisplay || item.id == VirtualReset) {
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
        const auto textColor = !item.enabled ? inactive : item.active ? Bar
                             : item.id == DestroyVirtual || item.id == ConfirmDestroy ? Red : Light;
        roundRect(g, bg, item.x, item.y, item.width, item.height, 7);
        if (item.id == RatioLock) {
            int x = item.x + item.width / 2, y = item.y + item.height / 2;
            Pen pen(Color(textColor), 1.6f);
            g.DrawRectangle(&pen, x - 6, y - 1, 12, 9);
            g.DrawArc(&pen, x - 4, y - 8, 8, 10, 155, item.active ? 230 : 160);
            return;
        }
        label(g, item.text, item.x, item.y, item.width, item.height, textColor,
              item.id == Smaller || item.id == Larger ? 18 : 13, item.active, true);
    });
}
