// SPDX-License-Identifier: MPL-2.0
// clang -fobjc-arc test_unpack_panel.m -framework AppKit -o /tmp/test-unpack-panel
#import "UnpackPanel.m"
#include <assert.h>

static NSDictionary *request;
static int cancelled, closed;
static void receive(const char *message) {
    if (!message) { closed++; return; }
    if (!*message) { cancelled++; return; }
    request = [NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:message length:strlen(message)] options:0 error:nil];
}
static void loadFixture(void) {
    [current update:@{@"archives":@[
        @{@"name":@"Script.pac", @"count":@3, @"scopes":@{@"scripts":@3,@".bin":@3}},
        @{@"name":@"Visual.pac", @"count":@7, @"scopes":@{@"images":@7,@".png":@7}}
    ]}];
}
int main(int argc, const char **argv) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        [NSApp finishLaunching];
        NSString *key = @"org.crysirror.unpack.test-nexas";
        [NSUserDefaults.standardUserDefaults removeObjectForKey:key];
        cs_unpack_show(1,"test-nexas",receive);
        assert(!current.start.enabled);
        loadFixture();
        assert(current.start.enabled && current.archive.numberOfItems == 3);
        assert([current.scope.titleOfSelectedItem containsString:@"10"]);
        [current.archive selectItemAtIndex:2];
        [current changeArchive:current.archive];
        assert([current.scope.titleOfSelectedItem containsString:@"7"]);
        [current.scope selectItemAtIndex:1];
        [current.format selectItemAtIndex:1];
        [current summary:nil];
        if (argc > 1) {
            NSView *view = current.window.contentView;
            current.window.appearance = [NSAppearance appearanceNamed:NSAppearanceNameAqua];
            [current.window displayIfNeeded];
            NSBitmapImageRep *rep = [view bitmapImageRepForCachingDisplayInRect:view.bounds];
            [view cacheDisplayInRect:view.bounds toBitmapImageRep:rep];
            NSGraphicsContext *ctx = [NSGraphicsContext graphicsContextWithBitmapImageRep:rep];
            [NSGraphicsContext saveGraphicsState];
            NSGraphicsContext.currentContext = ctx;
            [[NSColor colorWithWhite:0.95 alpha:1] setFill];
            NSRectFillUsingOperation(NSMakeRect(0,0,rep.pixelsWide,rep.pixelsHigh), NSCompositingOperationDestinationOver);
            [NSGraphicsContext restoreGraphicsState];
            [[rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}] writeToFile:[NSString stringWithUTF8String:argv[1]] atomically:YES];
        }
        [current startOrCancel:nil];
        assert([request[@"archive"] isEqual:@"Visual.pac"] && [request[@"scope"] isEqual:@"images"]);
        assert([request[@"format"] isEqual:@"png"] && current.running && !current.choose.enabled);
        [current startOrCancel:nil];
        assert(cancelled==1);
        [current update:@{@"cancelled":@YES}];
        assert(!current.running && current.choose.enabled);
        cs_unpack_close();
        assert(closed==1 && !current);
        cs_unpack_show(2,"test-other",receive);
        loadFixture();
        assert(current.format.indexOfSelectedItem==0 && current.archive.indexOfSelectedItem==0);
        cs_unpack_close();
        cs_unpack_show(3,"test-nexas",receive);
        loadFixture();
        assert(current.format.indexOfSelectedItem==1 && current.archive.indexOfSelectedItem==2);
        assert([current.scope.selectedItem.representedObject isEqual:@"images"]);
        cs_unpack_close();
        [NSUserDefaults.standardUserDefaults removeObjectForKey:key];
    }
}
