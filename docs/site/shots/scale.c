#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <wayland-client.h>
#include "wlr-output-management-unstable-v1-client-protocol.h"

static struct zwlr_output_manager_v1 *mgr;
static struct zwlr_output_head_v1 *head;
static uint32_t serial;
static int done, result;

static void noop() {}

static void head_finished(void *d, struct zwlr_output_head_v1 *h) {}
static const struct zwlr_output_head_v1_listener head_l = {
  .name = (void *)noop, .description = (void *)noop, .physical_size = (void *)noop,
  .mode = (void *)noop, .enabled = (void *)noop, .current_mode = (void *)noop,
  .position = (void *)noop, .transform = (void *)noop, .scale = (void *)noop,
  .finished = head_finished,
};
static void mgr_head(void *d, struct zwlr_output_manager_v1 *m, struct zwlr_output_head_v1 *h) {
  if (!head) { head = h; zwlr_output_head_v1_add_listener(h, &head_l, NULL); }
}
static void mgr_done(void *d, struct zwlr_output_manager_v1 *m, uint32_t s) { serial = s; done = 1; }
static const struct zwlr_output_manager_v1_listener mgr_l = {
  .head = mgr_head, .done = mgr_done, .finished = (void *)noop,
};
static void cfg_ok(void *d, struct zwlr_output_configuration_v1 *c) { result = 1; }
static void cfg_fail(void *d, struct zwlr_output_configuration_v1 *c) { result = -1; }
static const struct zwlr_output_configuration_v1_listener cfg_l = {
  .succeeded = cfg_ok, .failed = cfg_fail, .cancelled = cfg_fail,
};
static void reg_global(void *d, struct wl_registry *r, uint32_t name, const char *iface, uint32_t v) {
  if (!strcmp(iface, zwlr_output_manager_v1_interface.name))
    mgr = wl_registry_bind(r, name, &zwlr_output_manager_v1_interface, 1);
}
static const struct wl_registry_listener reg_l = { .global = reg_global, .global_remove = (void *)noop };

int main(int argc, char **argv) {
  if (argc != 4) { fprintf(stderr, "usage: scale <width> <height> <scale>\n"); return 2; }
  struct wl_display *dpy = wl_display_connect(NULL);
  if (!dpy) { fprintf(stderr, "scale: no wayland display\n"); return 1; }
  wl_registry_add_listener(wl_display_get_registry(dpy), &reg_l, NULL);
  wl_display_roundtrip(dpy);
  if (!mgr) { fprintf(stderr, "scale: no wlr-output-management\n"); return 1; }
  zwlr_output_manager_v1_add_listener(mgr, &mgr_l, NULL);
  while (!done && wl_display_dispatch(dpy) != -1);
  if (!head) { fprintf(stderr, "scale: no output\n"); return 1; }
  struct zwlr_output_configuration_v1 *cfg = zwlr_output_manager_v1_create_configuration(mgr, serial);
  zwlr_output_configuration_v1_add_listener(cfg, &cfg_l, NULL);
  struct zwlr_output_configuration_head_v1 *ch = zwlr_output_configuration_v1_enable_head(cfg, head);
  zwlr_output_configuration_head_v1_set_custom_mode(ch, atoi(argv[1]), atoi(argv[2]), 0);
  zwlr_output_configuration_head_v1_set_scale(ch, wl_fixed_from_double(atof(argv[3])));
  zwlr_output_configuration_v1_apply(cfg);
  while (!result && wl_display_dispatch(dpy) != -1);
  if (result != 1) { fprintf(stderr, "scale: compositor refused the configuration\n"); return 1; }
  return 0;
}
