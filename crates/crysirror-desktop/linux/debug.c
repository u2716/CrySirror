// SPDX-License-Identifier: MPL-2.0
#include <gtk/gtk.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/resource.h>
#include <unistd.h>

static GtkWidget *panel, *vsync_box, *speed_box, *resolution, *stats[4], *plots[4];
static guint timer;
static bool sync_on = true, immediate, changed;
static uint32_t quarters = 4;
static unsigned frames, cw, ch, ww, wh;
static double history[4][60], previous_cpu;
static gint64 tick;
static double cpu_time(void) {
  struct rusage usage;
  if (getrusage(RUSAGE_SELF, &usage))
    return -1;
  return usage.ru_utime.tv_sec + usage.ru_stime.tv_sec +
         (usage.ru_utime.tv_usec + usage.ru_stime.tv_usec) * 1e-6;
}
static double resident(void) {
#ifdef __linux__
  FILE *file = fopen("/proc/self/statm", "r");
  if (!file)
    return -1;
  long pages;
  int ok = fscanf(file, "%*s %ld", &pages);
  fclose(file);
  if (ok == 1)
    return (double)pages * sysconf(_SC_PAGESIZE) / 1048576.;
#endif
  return -1;
}
// A DRM device's utilization is device-wide. Do not guess which GPU is
// presenting on a multi-adapter system.
static double gpu_busy(void) {
  GDir *dir = g_dir_open("/sys/class/drm", 0, NULL);
  if (!dir)
    return -1;
  const char *name;
  double result = -1;
  int count = 0;
  while ((name = g_dir_read_name(dir))) {
    if (!g_str_has_prefix(name, "card") || !name[4] || name[4 + strspn(name + 4, "0123456789")])
      continue;
    count++;
    char *path = g_build_filename("/sys/class/drm", name, "device", "gpu_busy_percent", NULL);
    FILE *file = fopen(path, "r");
    g_free(path);
    if (file) {
      int n;
      if (fscanf(file, "%d", &n) == 1 && n >= 0 && n <= 100)
        result = n;
      fclose(file);
    }
  }
  g_dir_close(dir);
  return count == 1 ? result : -1;
}
static gboolean draw(GtkWidget *widget, cairo_t *cr, gpointer index) {
  int i = GPOINTER_TO_INT(index);
  int w = gtk_widget_get_allocated_width(widget), h = gtk_widget_get_allocated_height(widget);
  double peak = i == 0 ? 60 : 100;
  for (int j = 0; j < 60; j++)
    peak = MAX(peak, history[i][j]);
  double colors[][3] = {{.2, .52, .89}, {.15, .67, .43}, {.65, .37, .84}, {.91, .56, .18}};
  cairo_set_source_rgba(cr, .5, .5, .5, .1);
  cairo_paint(cr);
  cairo_set_source_rgb(cr, colors[i][0], colors[i][1], colors[i][2]);
  cairo_set_line_width(cr, 2);
  for (int j = 0; j < 60; j++) {
    double v = history[i][j];
    if (v < 0) {
      cairo_new_sub_path(cr);
      continue;
    }
    cairo_line_to(cr, 1 + j * (w - 2) / 59., h - 2 - v * (h - 4) / peak);
  }
  cairo_stroke(cr);
  return FALSE;
}
static gboolean sample(gpointer unused) {
  (void)unused;
  gint64 now = g_get_monotonic_time();
  double elapsed = (now - tick) * 1e-6, cpu = cpu_time();
  if (elapsed <= 0)
    return G_SOURCE_CONTINUE;
  double data[] = {frames / elapsed,
                   previous_cpu >= 0 && cpu >= previous_cpu ? 100 * (cpu - previous_cpu) / elapsed
                                                            : -1,
                   gpu_busy(), resident()};
  const char *units[] = {"fps", "%", "%", "MiB"};
  for (int i = 0; i < 4; i++) {
    memmove(history[i], history[i] + 1, 59 * sizeof(double));
    history[i][59] = data[i];
    char line[80];
    if (data[i] < 0)
      g_strlcpy(line, "Unavailable", sizeof line);
    else if (!i && frames)
      g_snprintf(line, sizeof line, "%.1f fps · %.1f ms", data[i], 1000 * elapsed / frames);
    else
      g_snprintf(line, sizeof line, "%.1f %s", data[i], units[i]);
    gtk_label_set_text(GTK_LABEL(stats[i]), line);
    gtk_widget_queue_draw(plots[i]);
  }
  char size[128];
  g_snprintf(size, sizeof size, "Canvas %u × %u    Window %u × %u    Last 60 seconds", cw, ch, ww,
             wh);
  gtk_label_set_text(GTK_LABEL(resolution), size);
  frames = 0;
  previous_cpu = cpu;
  tick = now;
  return G_SOURCE_CONTINUE;
}
static void update(GtkWidget *widget, gpointer reset) {
  (void)widget;
  if (reset) {
    gtk_toggle_button_set_active(GTK_TOGGLE_BUTTON(vsync_box), TRUE);
    gtk_combo_box_set_active(GTK_COMBO_BOX(speed_box), 2);
  }
  sync_on = !immediate || gtk_toggle_button_get_active(GTK_TOGGLE_BUTTON(vsync_box));
  int i = gtk_combo_box_get_active(GTK_COMBO_BOX(speed_box));
  if (i >= 0 && i < 6)
    quarters = 1u << i;
  changed = true;
}
static void closed(GtkWidget *widget, gpointer unused) {
  (void)widget;
  (void)unused;
  if (timer)
    g_source_remove(timer);
  timer = 0;
  panel = NULL;
}
bool cs_debug_configure(bool supported) {
  immediate = supported;
  sync_on = true;
  quarters = 4;
  changed = false;
  return true;
}
bool cs_debug_take_controls(bool *sync, uint32_t *speed) {
  if (!changed)
    return false;
  *sync = sync_on;
  *speed = quarters;
  changed = false;
  return true;
}
void cs_debug_presented(unsigned width, unsigned height, unsigned window_width,
                        unsigned window_height) {
  if (panel) {
    frames++;
    cw = width;
    ch = height;
    ww = window_width;
    wh = window_height;
  }
}
void cs_debug_show(const char *engine, const char *gpu, const char *backend, unsigned width,
                   unsigned height, unsigned window_width, unsigned window_height) {
  if (panel) {
    gtk_window_present(GTK_WINDOW(panel));
    return;
  }
  panel = gtk_window_new(GTK_WINDOW_TOPLEVEL);
  gtk_window_set_title(GTK_WINDOW(panel), "CrySirror — Debug");
  g_signal_connect(panel, "destroy", G_CALLBACK(closed), NULL);
  GtkWidget *grid = gtk_grid_new();
  gtk_container_set_border_width(GTK_CONTAINER(grid), 18);
  gtk_grid_set_row_spacing(GTK_GRID(grid), 12);
  gtk_grid_set_column_spacing(GTK_GRID(grid), 16);
  gtk_container_add(GTK_CONTAINER(panel), grid);
  char *header = g_strdup_printf("%s   ·   %s   ·   %s", engine, gpu, backend);
  gtk_grid_attach(GTK_GRID(grid), gtk_label_new(header), 0, 0, 3, 1);
  g_free(header);
  resolution = gtk_label_new("Sampling…");
  gtk_grid_attach(GTK_GRID(grid), resolution, 0, 1, 3, 1);
  const char *labels[] = {"Frame rate", "CPU · process", "GPU · device", "Resident size"};
  for (int i = 0; i < 4; i++) {
    for (int j = 0; j < 60; j++)
      history[i][j] = -1;
    stats[i] = gtk_label_new("—");
    plots[i] = gtk_drawing_area_new();
    gtk_widget_set_size_request(plots[i], 264, 54);
    gtk_widget_set_hexpand(plots[i], TRUE);
    gtk_widget_set_vexpand(plots[i], TRUE);
    gtk_widget_set_size_request(stats[i], 154, -1);
    gtk_grid_attach(GTK_GRID(grid), gtk_label_new(labels[i]), 0, 2 + i * 2, 1, 1);
    gtk_grid_attach(GTK_GRID(grid), stats[i], 0, 3 + i * 2, 1, 1);
    gtk_grid_attach(GTK_GRID(grid), plots[i], 1, 2 + i * 2, 2, 2);
    g_signal_connect(plots[i], "draw", G_CALLBACK(draw), GINT_TO_POINTER(i));
  }
  vsync_box = gtk_check_button_new_with_label(immediate ? "VSync" : "VSync (required)");
  gtk_toggle_button_set_active(GTK_TOGGLE_BUTTON(vsync_box), sync_on);
  gtk_widget_set_sensitive(vsync_box, immediate);
  speed_box = gtk_combo_box_text_new();
  const char *rates[] = {"0.25×", "0.5×", "1×", "2×", "4×", "8×"};
  for (int i = 0; i < 6; i++) {
    gtk_combo_box_text_append_text(GTK_COMBO_BOX_TEXT(speed_box), rates[i]);
    if (quarters == (1u << i))
      gtk_combo_box_set_active(GTK_COMBO_BOX(speed_box), i);
  }
  GtkWidget *reset = gtk_button_new_with_label("Reset");
  g_signal_connect(vsync_box, "toggled", G_CALLBACK(update), NULL);
  g_signal_connect(speed_box, "changed", G_CALLBACK(update), NULL);
  g_signal_connect(reset, "clicked", G_CALLBACK(update), GINT_TO_POINTER(1));
  gtk_grid_attach(GTK_GRID(grid), vsync_box, 0, 10, 1, 1);
  gtk_grid_attach(GTK_GRID(grid), gtk_label_new("Game speed"), 1, 10, 1, 1);
  gtk_grid_attach(GTK_GRID(grid), speed_box, 2, 10, 1, 1);
  gtk_grid_attach(GTK_GRID(grid), reset, 2, 11, 1, 1);
  cs_debug_presented(width, height, window_width, window_height);
  frames = 0;
  tick = g_get_monotonic_time();
  previous_cpu = cpu_time();
  timer = g_timeout_add(1000, sample, NULL);
  gtk_widget_show_all(panel);
}
void cs_debug_close(void) {
  if (panel)
    gtk_widget_destroy(panel);
}
