// SPDX-License-Identifier: MPL-2.0
// GTK implements the same string and selection ABI as the Win32 controls.
#include <gtk/gtk.h>
static GtkWidget *window, *boxes[3], *folder, *progress, *status, *start, *reveal;
static gunichar2 *directory;
static char *output;
static int event, busy, updating;
static void selected(GtkComboBox *box, gpointer data) {
  (void)box;
  (void)data;
  if (!updating)
    event = 2;
}
static void clicked(GtkButton *button, gpointer data) {
  (void)data;
  event = busy ? 4 : 3;
  gtk_widget_set_sensitive(GTK_WIDGET(button), FALSE);
}
static void opened(GtkButton *button, gpointer data) {
  (void)button;
  (void)data;
  if (!output)
    return;
  gchar *uri = g_filename_to_uri(output, NULL, NULL);
  if (uri) {
    g_app_info_launch_default_for_uri(uri, NULL, NULL);
    g_free(uri);
  }
}
static void closed(GtkWidget *widget, gpointer data) {
  (void)widget;
  (void)data;
  event = 1;
  window = NULL;
  g_clear_pointer(&directory, g_free);
  g_clear_pointer(&output, g_free);
}
int cs_tool_unpack_show(const gunichar2 *engine, const gunichar2 *initial) {
  if (window) {
    gtk_window_present(GTK_WINDOW(window));
    return 1;
  }
  window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
  event = busy = updating = 0;
  gchar *id = g_utf16_to_utf8(engine, -1, NULL, NULL, NULL);
  gchar *title = g_strdup_printf("CrySirror — Unpack Game · %s", id);
  gtk_window_set_title(GTK_WINDOW(window), title);
  g_free(id);
  g_free(title);
  g_signal_connect(window, "destroy", G_CALLBACK(closed), NULL);
  GtkWidget *grid = gtk_grid_new();
  gtk_grid_set_row_spacing(GTK_GRID(grid), 12);
  gtk_grid_set_column_spacing(GTK_GRID(grid), 16);
  gtk_container_set_border_width(GTK_CONTAINER(grid), 20);
  gtk_container_add(GTK_CONTAINER(window), grid);
  const char *labels[] = {"Source", "Export", "Format", "Save to"};
  for (int i = 0; i < 4; i++) {
    GtkWidget *label = gtk_label_new(labels[i]);
    gtk_widget_set_halign(label, GTK_ALIGN_START);
    gtk_grid_attach(GTK_GRID(grid), label, 0, i, 1, 1);
    if (i == 3)
      break;
    boxes[i] = gtk_combo_box_text_new();
    gtk_widget_set_sensitive(boxes[i], FALSE);
    gtk_widget_set_hexpand(boxes[i], TRUE);
    gtk_widget_set_size_request(boxes[i], 355, -1);
    GList *cells = gtk_cell_layout_get_cells(GTK_CELL_LAYOUT(boxes[i]));
    if (cells)
      g_object_set(cells->data, "ellipsize", PANGO_ELLIPSIZE_MIDDLE, "max-width-chars", 50, NULL);
    g_list_free(cells);
    gtk_grid_attach(GTK_GRID(grid), boxes[i], 1, i, 2, 1);
  }
  gtk_combo_box_text_append_text(GTK_COMBO_BOX_TEXT(boxes[2]), "Original files");
  gtk_combo_box_text_append_text(GTK_COMBO_BOX_TEXT(boxes[2]), "Convert images to PNG");
  g_signal_connect(boxes[0], "changed", G_CALLBACK(selected), NULL);
  folder =
      gtk_file_chooser_button_new("Choose output folder", GTK_FILE_CHOOSER_ACTION_SELECT_FOLDER);
  gchar *dest = g_utf16_to_utf8(initial, -1, NULL, NULL, NULL);
  const char *downloads = g_get_user_special_dir(G_USER_DIRECTORY_DOWNLOAD);
  if (!downloads || !g_file_test(downloads, G_FILE_TEST_IS_DIR))
    downloads = g_get_home_dir();
  gtk_file_chooser_set_filename(GTK_FILE_CHOOSER(folder), dest && *dest ? dest : downloads);
  g_free(dest);
  gtk_grid_attach(GTK_GRID(grid), folder, 1, 3, 2, 1);
  progress = gtk_progress_bar_new();
  gtk_grid_attach(GTK_GRID(grid), progress, 0, 4, 3, 1);
  status = gtk_label_new("Indexing files…");
  gtk_label_set_xalign(GTK_LABEL(status), 0);
  gtk_label_set_ellipsize(GTK_LABEL(status), PANGO_ELLIPSIZE_END);
  gtk_grid_attach(GTK_GRID(grid), status, 0, 5, 3, 1);
  reveal = gtk_button_new_with_label("Open output folder");
  gtk_widget_set_no_show_all(reveal, TRUE);
  gtk_widget_set_halign(reveal, GTK_ALIGN_START);
  gtk_grid_attach(GTK_GRID(grid), reveal, 0, 6, 2, 1);
  g_signal_connect(reveal, "clicked", G_CALLBACK(opened), NULL);
  start = gtk_button_new_with_label("Unpack");
  gtk_style_context_add_class(gtk_widget_get_style_context(start), "suggested-action");
  gtk_widget_set_sensitive(start, FALSE);
  gtk_widget_set_size_request(start, 108, -1);
  gtk_grid_attach(GTK_GRID(grid), start, 2, 6, 1, 1);
  g_signal_connect(start, "clicked", G_CALLBACK(clicked), NULL);
  gtk_widget_show_all(window);
  gtk_window_present(GTK_WINDOW(window));
  return 1;
}
void cs_tool_unpack_clear(int slot) {
  updating = 1;
  gtk_combo_box_text_remove_all(GTK_COMBO_BOX_TEXT(boxes[slot]));
  updating = 0;
}
void cs_tool_unpack_add(int slot, const gunichar2 *text) {
  gchar *s = g_utf16_to_utf8(text, -1, NULL, NULL, NULL);
  gtk_combo_box_text_append_text(GTK_COMBO_BOX_TEXT(boxes[slot]), s);
  g_free(s);
}
void cs_tool_unpack_select(int slot, int index) {
  updating = 1;
  gtk_combo_box_set_active(GTK_COMBO_BOX(boxes[slot]), index);
  updating = 0;
}
int cs_tool_unpack_index(int slot) { return gtk_combo_box_get_active(GTK_COMBO_BOX(boxes[slot])); }
int cs_tool_unpack_poll(void) {
  int e = event;
  event = 0;
  return e;
}
const gunichar2 *cs_tool_unpack_path(void) {
  static const gunichar2 empty[] = {0};
  gchar *dir = gtk_file_chooser_get_filename(GTK_FILE_CHOOSER(folder));
  g_free(directory);
  directory = dir ? g_utf8_to_utf16(dir, -1, NULL, NULL, NULL) : NULL;
  g_free(dir);
  return directory ? directory : empty;
}
void cs_tool_unpack_update(const gunichar2 *text, int percent, int state, const gunichar2 *path) {
  gchar *s = g_utf16_to_utf8(text, -1, NULL, NULL, NULL);
  gtk_label_set_text(GTK_LABEL(status), s);
  gtk_widget_set_tooltip_text(status, s);
  g_free(s);
  gtk_progress_bar_set_fraction(GTK_PROGRESS_BAR(progress), percent / 100.0);
  if (state < 0)
    return;
  busy = state == 1;
  for (int i = 0; i < 3; i++)
    gtk_widget_set_sensitive(boxes[i], state == 0);
  gtk_widget_set_sensitive(folder, state == 0);
  gtk_button_set_label(GTK_BUTTON(start), busy ? "Cancel" : "Unpack");
  gtk_widget_set_sensitive(start, state != 2);
  g_free(output);
  output = *path ? g_utf16_to_utf8(path, -1, NULL, NULL, NULL) : NULL;
  gtk_widget_set_visible(reveal, output != NULL);
}
void cs_tool_unpack_close(void) {
  if (window)
    gtk_widget_destroy(window);
}
