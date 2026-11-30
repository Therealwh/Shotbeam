/* Drag on the private Sway seat; headless Sway has no physical pointer. */
#include <linux/input-event-codes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <time.h>
#include <wayland-client.h>

#include "virtual-pointer.h"

static void bind_pointer_manager(void *data, struct wl_registry *registry,
        uint32_t name, const char *interface, uint32_t version) {
    struct zwlr_virtual_pointer_manager_v1 **manager = data;
    if (version >= 1 && strcmp(interface, zwlr_virtual_pointer_manager_v1_interface.name) == 0) {
        *manager = wl_registry_bind(registry, name, &zwlr_virtual_pointer_manager_v1_interface, 1);
    }
}

static void ignore_removal(void *data, struct wl_registry *registry, uint32_t name) {
    (void)data;
    (void)registry;
    (void)name;
}

static uint32_t timestamp(void) {
    struct timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    return (uint32_t)((uint64_t)now.tv_sec * 1000 + now.tv_nsec / 1000000);
}

int main(int argc, char **argv) {
    unsigned x, y, end_x, end_y, width, height;
    if (argc != 7 || sscanf(argv[1], "%u", &x) != 1 || sscanf(argv[2], "%u", &y) != 1 ||
            sscanf(argv[3], "%u", &end_x) != 1 || sscanf(argv[4], "%u", &end_y) != 1 ||
            sscanf(argv[5], "%u", &width) != 1 || sscanf(argv[6], "%u", &height) != 1 ||
            x >= width || end_x >= width || y >= height || end_y >= height) {
        fputs("Expected start/end coordinates and private desktop width/height\n", stderr);
        return 2;
    }

    struct wl_display *display = wl_display_connect(NULL);
    if (!display) {
        fputs("Could not connect to Sway\n", stderr);
        return 1;
    }
    struct wl_registry *registry = wl_display_get_registry(display);
    struct zwlr_virtual_pointer_manager_v1 *manager = NULL;
    const struct wl_registry_listener listener = { bind_pointer_manager, ignore_removal };
    wl_registry_add_listener(registry, &listener, &manager);
    if (wl_display_roundtrip(display) < 0 || !manager) {
        fputs("Sway did not advertise a virtual pointer manager\n", stderr);
        wl_display_disconnect(display);
        return 1;
    }

    struct zwlr_virtual_pointer_v1 *pointer =
        zwlr_virtual_pointer_manager_v1_create_virtual_pointer(manager, NULL);
    if (wl_display_roundtrip(display) < 0) {
        wl_display_disconnect(display);
        return 1;
    }
    /* Allow slurp to bind wl_pointer after the seat advertises its new capability. */
    struct timespec settle = { .tv_nsec = 500000000 };
    nanosleep(&settle, NULL);
    /* Aim at pixel centers so coordinate conversion cannot truncate to a neighbor. */
    zwlr_virtual_pointer_v1_motion_absolute(pointer, timestamp(), 2 * x + 1, 2 * y + 1,
        2 * width, 2 * height);
    zwlr_virtual_pointer_v1_frame(pointer);
    if (wl_display_roundtrip(display) < 0) {
        wl_display_disconnect(display);
        return 1;
    }
    zwlr_virtual_pointer_v1_button(pointer, timestamp(), BTN_LEFT, WL_POINTER_BUTTON_STATE_PRESSED);
    zwlr_virtual_pointer_v1_frame(pointer);
    zwlr_virtual_pointer_v1_motion_absolute(pointer, timestamp(), 2 * end_x + 1, 2 * end_y + 1,
        2 * width, 2 * height);
    zwlr_virtual_pointer_v1_frame(pointer);
    zwlr_virtual_pointer_v1_button(pointer, timestamp(), BTN_LEFT, WL_POINTER_BUTTON_STATE_RELEASED);
    zwlr_virtual_pointer_v1_frame(pointer);
    int status = wl_display_roundtrip(display);
    zwlr_virtual_pointer_v1_destroy(pointer);
    zwlr_virtual_pointer_manager_v1_destroy(manager);
    wl_registry_destroy(registry);
    wl_display_disconnect(display);
    return status < 0;
}
