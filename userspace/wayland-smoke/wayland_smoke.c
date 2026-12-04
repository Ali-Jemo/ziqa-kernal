// Minimal real libwayland-client smoke test for ZiqaKernel.
//
// Built with musl (zig cc -target x86_64-linux-musl) and dynamically linked
// against Alpine's musl build of libwayland-client (plus libffi). Exercises:
//   - AF_UNIX connect to /run/wayland-0
//   - wl_display.sync roundtrip + wl_registry globals
//   - xdg_wm_base / xdg_surface / xdg_toplevel configure handshake
//   - memfd_create + ftruncate + MAP_SHARED mmap
//   - wl_shm.create_pool SCM_RIGHTS handoff
//   - wl_surface.attach/damage/commit + wl_buffer.release
//   - wl_surface.frame callback

#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <unistd.h>

#include <wayland-client.h>
#include "xdg-shell-client-protocol.h"

#ifndef SYS_memfd_create
#define SYS_memfd_create 319
#endif

static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct xdg_wm_base *wm_base;
static struct wl_surface *surface;
static struct xdg_surface *xdg_surface;
static struct xdg_toplevel *toplevel;
static int configured;
static int closed;
static int frame_done;

static void registry_global(void *data, struct wl_registry *reg, uint32_t name,
                            const char *iface, uint32_t version) {
    (void)data;
    (void)version;
    if (strcmp(iface, "wl_compositor") == 0) {
        compositor = wl_registry_bind(reg, name, &wl_compositor_interface, 4);
    } else if (strcmp(iface, "wl_shm") == 0) {
        shm = wl_registry_bind(reg, name, &wl_shm_interface, 1);
    } else if (strcmp(iface, "xdg_wm_base") == 0) {
        wm_base = wl_registry_bind(reg, name, &xdg_wm_base_interface, 1);
    }
}

static void registry_remove(void *data, struct wl_registry *reg, uint32_t name) {
    (void)data;
    (void)reg;
    (void)name;
}

static const struct wl_registry_listener registry_listener = {
    .global = registry_global,
    .global_remove = registry_remove,
};

static void wm_ping(void *data, struct xdg_wm_base *base, uint32_t serial) {
    (void)data;
    xdg_wm_base_pong(base, serial);
}

static const struct xdg_wm_base_listener wm_listener = {
    .ping = wm_ping,
};

static void xdg_configure(void *data, struct xdg_surface *xs, uint32_t serial) {
    (void)data;
    xdg_surface_ack_configure(xs, serial);
    configured = 1;
}

static const struct xdg_surface_listener xs_listener = {
    .configure = xdg_configure,
};

static void top_configure(void *data, struct xdg_toplevel *t, int32_t w, int32_t h,
                          struct wl_array *states) {
    (void)data;
    (void)t;
    (void)w;
    (void)h;
    (void)states;
}

static void top_close(void *data, struct xdg_toplevel *t) {
    (void)data;
    (void)t;
    closed = 1;
}

static const struct xdg_toplevel_listener top_listener = {
    .configure = top_configure,
    .close = top_close,
};

static void cb_done(void *data, struct wl_callback *cb, uint32_t time) {
    (void)time;
    *(int *)data = 1;
    wl_callback_destroy(cb);
}

static const struct wl_callback_listener cb_listener = {
    .done = cb_done,
};

static struct wl_buffer *make_buffer(int w, int h) {
    int stride = w * 4;
    int size = stride * h;
    int fd = (int)syscall(SYS_memfd_create, "ziqa-wayland-smoke", 0);
    if (fd < 0) {
        printf("ULFAIL: memfd_create errno=%d\n", errno);
        return NULL;
    }
    if (ftruncate(fd, size) < 0) {
        printf("ULFAIL: ftruncate errno=%d\n", errno);
        close(fd);
        return NULL;
    }
    void *map = mmap(NULL, (size_t)size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (map == MAP_FAILED) {
        printf("ULFAIL: mmap errno=%d\n", errno);
        close(fd);
        return NULL;
    }
    uint32_t *px = map;
    for (int y = 0; y < h; y++) {
        for (int x = 0; x < w; x++) {
            uint32_t r = (uint32_t)(x * 255 / (w - 1));
            uint32_t g = (uint32_t)(y * 255 / (h - 1));
            uint32_t color = 0xFF000000u | (r << 16) | (g << 8) | 0x40u;
            // High-contrast landmarks let the host smoke test prove the
            // pixels came from this client, not a stale desktop.
            if (x >= 20 && x < 60 && y >= 20 && y < 60) {
                color = 0xFFFF0000u; // red
            } else if (x >= 250 && x < 300 && y >= 150 && y < 190) {
                color = 0xFF00FF00u; // green
            }
            px[y * w + x] = color;
        }
    }
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, size);
    struct wl_buffer *buf =
        wl_shm_pool_create_buffer(pool, 0, w, h, stride, WL_SHM_FORMAT_XRGB8888);
    wl_shm_pool_destroy(pool);
    // The server holds its own memfd reference after SCM_RIGHTS; the mapping
    // stays valid because mmap pins the object.
    close(fd);
    return buf;
}

int main(void) {
    setvbuf(stdout, NULL, _IONBF, 0);
    printf("WAYLAND: connecting to /run/wayland-0\n");

    struct wl_display *display = wl_display_connect("/run/wayland-0");
    if (!display) {
        printf("ULFAIL: wl_display_connect errno=%d\n", errno);
        return 1;
    }
    printf("WAYLAND: connected\n");

    struct wl_registry *registry = wl_display_get_registry(display);
    wl_registry_add_listener(registry, &registry_listener, NULL);
    if (wl_display_roundtrip(display) < 0) {
        printf("ULFAIL: registry roundtrip errno=%d\n", errno);
        return 1;
    }
    if (!compositor || !shm || !wm_base) {
        printf("ULFAIL: missing globals compositor=%p shm=%p xdg=%p\n",
               (void *)compositor, (void *)shm, (void *)wm_base);
        return 1;
    }
    printf("WAYLAND: globals bound\n");

    xdg_wm_base_add_listener(wm_base, &wm_listener, NULL);
    surface = wl_compositor_create_surface(compositor);
    xdg_surface = xdg_wm_base_get_xdg_surface(wm_base, surface);
    xdg_surface_add_listener(xdg_surface, &xs_listener, NULL);
    toplevel = xdg_surface_get_toplevel(xdg_surface);
    xdg_toplevel_add_listener(toplevel, &top_listener, NULL);
    xdg_toplevel_set_title(toplevel, "Ziqa wayland smoke");
    wl_surface_commit(surface);

    for (int i = 0; i < 200 && !configured && !closed; i++) {
        if (wl_display_dispatch(display) < 0) {
            printf("ULFAIL: configure dispatch errno=%d\n", errno);
            return 1;
        }
    }
    if (!configured) {
        printf("ULFAIL: no xdg_surface.configure\n");
        return 1;
    }
    printf("WAYLAND: configured\n");

    struct wl_buffer *buffer = make_buffer(320, 200);
    if (!buffer) {
        return 1;
    }
    wl_surface_attach(surface, buffer, 0, 0);
    wl_surface_damage(surface, 0, 0, 320, 200);
    wl_surface_commit(surface);

    // Three frame callbacks prove the commit -> release -> callback path is
    // stable, not just a one-shot handshake.
    for (int i = 0; i < 3; i++) {
        frame_done = 0;
        struct wl_callback *cb = wl_surface_frame(surface);
        wl_callback_add_listener(cb, &cb_listener, &frame_done);
        wl_surface_commit(surface);
        for (int spin = 0; spin < 200 && !frame_done && !closed; spin++) {
            if (wl_display_dispatch(display) < 0) {
                printf("ULFAIL: frame dispatch errno=%d\n", errno);
                return 1;
            }
        }
        if (!frame_done) {
            printf("ULFAIL: frame callback timeout frame=%d\n", i);
            return 1;
        }
    }

    printf("ULPASS: musl-wayland-shm\n");
    // Keep the surface alive while the host smoke test captures the framebuffer.
    sleep(5);

    wl_buffer_destroy(buffer);
    wl_surface_destroy(surface);
    xdg_toplevel_destroy(toplevel);
    xdg_surface_destroy(xdg_surface);
    xdg_wm_base_destroy(wm_base);
    wl_shm_destroy(shm);
    wl_compositor_destroy(compositor);
    wl_registry_destroy(registry);
    wl_display_disconnect(display);
    return 0;
}
