// SPDX-License-Identifier: MPL-2.0
// Standalone GTK smoke test. Run under a desktop session or xvfb-run.
// cc test_tools.c $(pkg-config --cflags --libs gtk+-3.0) -o /tmp/test-tools
#include "host.c"
#include "unpack.c"
#define closed debug_closed
#include "debug.c"
#undef closed

static void check_menu(void) {
  static const char *ids[] = {"open-saves", "restart", "size-100", "size-150", "size-200",
                              "screenshot", "unpack",  "debug",    "settings"};
  cs_gtk_menu(0);
  GList *rows = gtk_container_get_children(GTK_CONTAINER(gtk_bin_get_child(GTK_BIN(host))));
  unsigned count = 0;
  for (GList *row = rows; row; row = row->next) {
    if (!GTK_IS_BUTTON(row->data))
      continue;
    g_assert_cmpuint(count, <, G_N_ELEMENTS(ids));
    cs_gtk_menu(0);
    gtk_button_clicked(GTK_BUTTON(row->data));
    char *expected = g_strconcat("crysirror:", ids[count++], NULL);
    g_assert_cmpstr(cs_gtk_command(), ==, expected);
    g_free(expected);
    g_assert_null(cs_gtk_command());
    g_assert_false(gtk_widget_get_visible(host));
  }
  g_assert_cmpuint(count, ==, G_N_ELEMENTS(ids));
  g_list_free(rows);
  cs_gtk_close();
  cs_gtk_menu(1);
  lost_focus(host, NULL, NULL);
  g_assert_true(gtk_widget_get_visible(host));
  cs_gtk_close();
  uint8_t pixels[400 * 36 * 4], hover[sizeof pixels];
  cs_gtk_header(pixels, 400, 36, "CrySirror", 0, 0, 0);
  cs_gtk_header(hover, 400, 36, "CrySirror", 1, 0, 0);
  g_assert_true(memcmp(pixels, hover, sizeof pixels) != 0);
  for (unsigned i = 3; i < sizeof pixels; i += 4)
    g_assert_cmpint(pixels[i], ==, 255);
}
static void check_unpack(void) {
  gunichar2 *label = g_utf8_to_utf16("テスト", -1, NULL, NULL, NULL);
  gunichar2 *dest = g_utf8_to_utf16(g_get_tmp_dir(), -1, NULL, NULL, NULL);
  gunichar2 empty[] = {0};
  g_assert_true(cs_tool_unpack_show(label, dest));
  gchar *selected_path = g_utf16_to_utf8(cs_tool_unpack_path(), -1, NULL, NULL, NULL);
  g_assert_true(g_file_test(selected_path, G_FILE_TEST_IS_DIR));
  g_free(selected_path);
  cs_tool_unpack_add(0, label);
  cs_tool_unpack_add(0, label);
  cs_tool_unpack_select(0, 0);
  g_assert_cmpint(cs_tool_unpack_poll(), ==, 0);
  gtk_combo_box_set_active(GTK_COMBO_BOX(boxes[0]), 1);
  g_assert_cmpint(cs_tool_unpack_poll(), ==, 2);
  g_assert_cmpint(cs_tool_unpack_index(0), ==, 1);
  cs_tool_unpack_update(label, 0, 0, empty);
  g_assert_cmpstr(gtk_label_get_text(GTK_LABEL(status)), ==, "テスト");
  gtk_button_clicked(GTK_BUTTON(start));
  g_assert_cmpint(cs_tool_unpack_poll(), ==, 3);
  cs_tool_unpack_update(label, 35, 1, empty);
  g_assert_false(gtk_widget_get_sensitive(folder));
  g_assert_cmpfloat(gtk_progress_bar_get_fraction(GTK_PROGRESS_BAR(progress)), ==, 0.35);
  gtk_button_clicked(GTK_BUTTON(start));
  g_assert_cmpint(cs_tool_unpack_poll(), ==, 4);
  cs_tool_unpack_update(label, 100, 0, dest);
  g_assert_true(gtk_widget_get_visible(reveal));
  cs_tool_unpack_close();
  g_assert_cmpint(cs_tool_unpack_poll(), ==, 1);
  g_free(label);
  g_free(dest);
}
static void check_debug(void) {
  bool sync;
  uint32_t speed;
  g_assert_true(cs_debug_configure(true));
  cs_debug_show("test", "gpu", "backend", 800, 600, 800, 600);
  gtk_toggle_button_set_active(GTK_TOGGLE_BUTTON(vsync_box), false);
  gtk_combo_box_set_active(GTK_COMBO_BOX(speed_box), 5);
  g_assert_true(cs_debug_take_controls(&sync, &speed));
  g_assert_false(sync);
  g_assert_cmpint(speed, ==, 32);
  g_assert_false(cs_debug_take_controls(&sync, &speed));
  update(NULL, GINT_TO_POINTER(1));
  g_assert_true(cs_debug_take_controls(&sync, &speed));
  g_assert_true(sync);
  g_assert_cmpint(speed, ==, 4);
  cs_debug_presented(800, 600, 1600, 1200);
  tick -= 1000000;
  sample(NULL);
  g_assert_cmpfloat(history[0][59], >, 0.);
  cs_debug_close();
  g_assert_cmpuint(timer, ==, 0);
  cs_debug_configure(false);
  cs_debug_show("test", "gpu", "backend", 800, 600, 800, 600);
  g_assert_false(gtk_widget_get_sensitive(vsync_box));
  cs_debug_close();
}
int main(int argc, char **argv) {
  gtk_init(&argc, &argv);
  check_menu();
  check_unpack();
  check_debug();
  return 0;
}
