/* X11 / Xwayland 刷新率探针：打印当前 CRTC 模式，以及 gpui-pre-linux 0.3.14
 * `mode_refresh_rate()` 会推导出的帧周期。
 *
 * 为什么需要它：gpui 的 X11 后端没有帧回调，完全靠一个 calloop 定时器按
 * “当前 XRandR 模式刷新率”自己驱动出帧（x11/client.rs `start_refresh_loop`）。
 * 模式查不到时硬回退 `Duration::from_millis(16)`（= 62.5Hz）并只记一条
 * `log::error!` —— 而 qaqh-gpui 没有安装 logger，这条错误会被静默吞掉。
 * 于是「X11 下稳定 60 帧」最常见的成因就是 XRandR 模式探测失败。
 *
 * 构建与运行：
 *   cc -O2 -o /tmp/x11-refresh-probe desktop/scripts/x11-refresh-probe.c -lX11 -lXrandr
 *   DISPLAY=:0 XAUTHORITY=$XDG_RUNTIME_DIR/xauth_* /tmp/x11-refresh-probe
 *
 * 实测参考（KDE Plasma 6 / Xwayland / 1920x1080@240）：239.88Hz → 4168us → 239.92Hz，
 * 说明本机 Xwayland 的模式推导是对的，问题不在 X11 回退分支。
 */
#include <X11/Xlib.h>
#include <X11/extensions/Xrandr.h>
#include <stdio.h>

int main(void) {
    Display *dpy = XOpenDisplay(NULL);
    if (!dpy) {
        fprintf(stderr, "cannot open X display\n");
        return 1;
    }
    Window root = DefaultRootWindow(dpy);
    XRRScreenResources *res = XRRGetScreenResourcesCurrent(dpy, root);
    if (!res) {
        fprintf(stderr, "RandR 1.2 unavailable\n");
        return 1;
    }
    printf("crtcs=%d modes=%d\n", res->ncrtc, res->nmode);
    for (int i = 0; i < res->ncrtc; i++) {
        XRRCrtcInfo *crtc = XRRGetCrtcInfo(dpy, res, res->crtcs[i]);
        if (!crtc) {
            continue;
        }
        XRRModeInfo *mi = NULL;
        for (int j = 0; j < res->nmode; j++) {
            if (res->modes[j].id == crtc->mode) {
                mi = &res->modes[j];
                break;
            }
        }
        if (!mi) {
            printf("crtc %lu: mode %lu not found -> gpui fallback 16ms (62.5 Hz)\n",
                   res->crtcs[i], crtc->mode);
        } else if (mi->dotClock == 0 || mi->hTotal == 0 || mi->vTotal == 0) {
            printf("crtc %lu: %ux%u zero timing -> gpui fallback 16ms (62.5 Hz)\n",
                   res->crtcs[i], mi->width, mi->height);
        } else {
            double hz = (double)mi->dotClock / ((double)mi->hTotal * mi->vTotal);
            long mhz = (long)mi->dotClock * 1000L / ((long)mi->hTotal * mi->vTotal);
            long us = 1000000000L / mhz;
            printf("crtc %lu: %ux%u '%s' dotClock=%lu hTotal=%u vTotal=%u\n"
                   "  xrandr=%.2f Hz | gpui period=%ld us => %.2f Hz\n",
                   res->crtcs[i], mi->width, mi->height, mi->name ? mi->name : "?",
                   mi->dotClock, mi->hTotal, mi->vTotal, hz, us, 1000000.0 / us);
        }
        XRRFreeCrtcInfo(crtc);
    }
    XRRFreeScreenResources(res);
    XCloseDisplay(dpy);
    return 0;
}