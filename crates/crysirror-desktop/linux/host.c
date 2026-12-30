// SPDX-License-Identifier: MPL-2.0
// winit owns the game surface. GTK owns the tools and never re-parents it.
#include <gtk/gtk.h>
#include <stdint.h>

static GtkWidget *host;
static const char *pending;
static gboolean fallback;
static void picked(GtkButton *button, gpointer command) {
  (void)button;
  pending = command;
  if (!fallback)
    gtk_widget_hide(host);
}
static gboolean dismiss(GtkWidget *widget, GdkEvent *event, gpointer data) {
  (void)event;
  (void)data;
  if (fallback)
    gtk_window_iconify(GTK_WINDOW(widget));
  else
    gtk_widget_hide(widget);
  return TRUE;
}
static gboolean lost_focus(GtkWidget *widget, GdkEventFocus *event, gpointer data) {
  (void)event;
  (void)data;
  if (!fallback)
    gtk_widget_hide(widget);
  return FALSE;
}
void cs_gtk_menu(int persistent) {
  fallback = persistent;
  if (!host) {
    host = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    gtk_window_set_title(GTK_WINDOW(host), "CrySirror");
    gtk_window_set_resizable(GTK_WINDOW(host), FALSE);
    gtk_window_set_decorated(GTK_WINDOW(host), fallback);
    gtk_window_set_skip_taskbar_hint(GTK_WINDOW(host), !fallback);
    gtk_window_set_type_hint(GTK_WINDOW(host),
                             fallback ? GDK_WINDOW_TYPE_HINT_NORMAL : GDK_WINDOW_TYPE_HINT_UTILITY);
    g_signal_connect(host, "focus-out-event", G_CALLBACK(lost_focus), NULL);
    gtk_window_set_position(GTK_WINDOW(host), GTK_WIN_POS_MOUSE);
    g_signal_connect(host, "delete-event", G_CALLBACK(dismiss), NULL);
    GtkWidget *box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 2);
    gtk_container_set_border_width(GTK_CONTAINER(box), 8);
    gtk_container_add(GTK_CONTAINER(host), box);
    static const char *const rows[][2] = {{"Open Save Folder", "crysirror:open-saves"},
                                          {"Restart…", "crysirror:restart"},
                                          {NULL, NULL},
                                          {"Window Size 1×", "crysirror:size-100"},
                                          {"Window Size 1.5×", "crysirror:size-150"},
                                          {"Window Size 2×", "crysirror:size-200"},
                                          {"Save Screenshot", "crysirror:screenshot"},
                                          {NULL, NULL},
                                          {"Unpack Game…", "crysirror:unpack"},
                                          {"Debug…", "crysirror:debug"},
                                          {"Settings…", "crysirror:settings"}};
    for (unsigned i = 0; i < G_N_ELEMENTS(rows); i++) {
      GtkWidget *item;
      if (!rows[i][0])
        item = gtk_separator_new(GTK_ORIENTATION_HORIZONTAL);
      else {
        item = gtk_button_new_with_label(rows[i][0]);
        gtk_button_set_relief(GTK_BUTTON(item), GTK_RELIEF_NONE);
        gtk_widget_set_size_request(item, 218, -1);
        gtk_label_set_xalign(GTK_LABEL(gtk_bin_get_child(GTK_BIN(item))), 0);
        g_signal_connect(item, "clicked", G_CALLBACK(picked), (gpointer)rows[i][1]);
      }
      gtk_box_pack_start(GTK_BOX(box), item, FALSE, FALSE, 0);
    }
  }
  gtk_widget_show_all(host);
  gtk_window_present(GTK_WINDOW(host));
}
const char *cs_gtk_command(void) {
  const char *command = pending;
  pending = NULL;
  return command;
}
void cs_gtk_close(void) {
  if (host)
    gtk_widget_destroy(host);
  host = NULL;
  pending = NULL;
}
int cs_gtk_restart(void) {
  GtkWidget *dialog =
      gtk_message_dialog_new(NULL, GTK_DIALOG_MODAL, GTK_MESSAGE_QUESTION, GTK_BUTTONS_YES_NO,
                             "Restart the game? Unsaved progress will be lost.");
  gtk_dialog_set_default_response(GTK_DIALOG(dialog), GTK_RESPONSE_NO);
  int result = gtk_dialog_run(GTK_DIALOG(dialog));
  gtk_widget_destroy(dialog);
  return result == GTK_RESPONSE_YES;
}
void cs_gtk_error(const char *message) {
  GtkWidget *dialog =
      gtk_message_dialog_new(NULL, 0, GTK_MESSAGE_ERROR, GTK_BUTTONS_CLOSE, "%s", message);
  g_signal_connect_swapped(dialog, "response", G_CALLBACK(gtk_widget_destroy), dialog);
  gtk_widget_show(dialog);
}

// Cairo emits opaque BGRA on little endian hosts. Only rasterize a new
// strip when title, size, button hover, theme or maximization changes.
void cs_gtk_header(uint8_t *bytes, int width, int h, const char *title, int hover, int dark,
                   int maximized) {
  cairo_surface_t *surface =
      cairo_image_surface_create_for_data(bytes, CAIRO_FORMAT_ARGB32, width, h, width * 4);
  cairo_t *cr = cairo_create(surface);
  double bg = dark ? .16 : .94, fg = dark ? .94 : .16;
  cairo_set_source_rgb(cr, bg, bg, bg);
  cairo_paint(cr);
  cairo_set_source_rgba(cr, fg, fg, fg, .2);
  cairo_rectangle(cr, 0, h - 1, width, 1);
  cairo_fill(cr);
  double b = MIN((double)h, width / 4.0);
  for (int i = 1; i <= 4; i++) {
    double x = i == 1 ? b / 2 : width - (4.5 - i) * b;
    cairo_save(cr);
    cairo_translate(cr, x, h * .5);
    cairo_scale(cr, b / 36., b / 36.);
    if (i == hover) {
      if (i == 4)
        cairo_set_source_rgb(cr, .84, .18, .22);
      else
        cairo_set_source_rgba(cr, fg, fg, fg, .13);
      cairo_arc(cr, 0, 0, 14, 0, 2 * G_PI);
      cairo_fill(cr);
    }
    double ink = i == 4 && i == hover ? 1 : fg;
    cairo_set_source_rgb(cr, ink, ink, ink);
    cairo_set_line_width(cr, 1.6);
    if (i == 1)
      for (int y = -5; y <= 5; y += 5) {
        cairo_move_to(cr, -7, y);
        cairo_line_to(cr, 7, y);
      }
    if (i == 2) {
      cairo_move_to(cr, -5, 3);
      cairo_line_to(cr, 5, 3);
    }
    if (i == 3) {
      if (maximized) {
        cairo_rectangle(cr, -6, -3, 9, 9);
        cairo_move_to(cr, -3, -6);
        cairo_line_to(cr, 6, -6);
        cairo_line_to(cr, 6, 3);
      } else
        cairo_rectangle(cr, -5, -5, 10, 10);
    }
    if (i == 4) {
      cairo_move_to(cr, -5, -5);
      cairo_line_to(cr, 5, 5);
      cairo_move_to(cr, -5, 5);
      cairo_line_to(cr, 5, -5);
    }
    cairo_stroke(cr);
    cairo_restore(cr);
  }
  if (width > 5 * h) {
    PangoLayout *layout = pango_cairo_create_layout(cr);
    PangoFontDescription *font = pango_font_description_from_string("Sans Semi-Bold");
    pango_font_description_set_absolute_size(font, h * .36 * PANGO_SCALE);
    pango_layout_set_font_description(layout, font);
    pango_layout_set_text(layout, title, -1);
    pango_layout_set_single_paragraph_mode(layout, TRUE);
    pango_layout_set_width(layout, (width - 5 * h) * PANGO_SCALE);
    pango_layout_set_ellipsize(layout, PANGO_ELLIPSIZE_END);
    int tw, th;
    pango_layout_get_pixel_size(layout, &tw, &th);
    cairo_move_to(cr, MIN((width - tw) / 2, width - tw - 3 * h - h / 2), (h - th) / 2);
    cairo_set_source_rgb(cr, fg, fg, fg);
    pango_cairo_show_layout(cr, layout);
    pango_font_description_free(font);
    g_object_unref(layout);
  }
  cairo_destroy(cr);
  cairo_surface_flush(surface);
  cairo_surface_destroy(surface);
}

int cs_gtk_reveal(const char *path) {
  char *uri = g_filename_to_uri(path, NULL, NULL);
  if (!uri)
    return 0;
  gboolean ok = g_app_info_launch_default_for_uri(uri, NULL, NULL);
  g_free(uri);
  return ok;
}
