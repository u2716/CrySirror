// SPDX-License-Identifier: MPL-2.0
// clang -fobjc-arc test_debug_panel.m -framework AppKit -framework IOKit -o /tmp/test-debug-panel
#import "DebugPanel.m"
#include <assert.h>

@interface GraphProbe : CSDebugGraph
- (void)check;
@end
@implementation GraphProbe
- (void)check {
    for (int i = 0; i < 74; i++) [self append:i gaps:0];
    assert(count == 60 && points[0] == 14 && points[59] == 73);
    [self append:76 gaps:2];
    assert(isnan(points[57]) && isnan(points[58]) && points[59] == 76);
    [self append:200 gaps:120];
    assert(isnan(points[0]) && isnan(points[58]) && points[59] == 200);
}
@end

static BOOL hasLabel(NSString *text) {
    for (NSTextField *label in monitor.subviews)
        if ([label isKindOfClass:NSTextField.class] && [label.stringValue isEqual:text]) return YES;
    return NO;
}

static void checkControls(void) {
    NSSwitch *toggle = nil;
    NSSegmentedControl *rates = nil;
    for (NSView *view in monitor.subviews) {
        if ([view isKindOfClass:NSSwitch.class]) toggle = (NSSwitch *)view;
        if ([view isKindOfClass:NSSegmentedControl.class]) rates = (NSSegmentedControl *)view;
    }
    bool sync;
    uint32_t quarters;
    assert(toggle && toggle.state == NSControlStateValueOn && toggle.enabled);
    assert(rates.segmentCount == 6 && rates.selectedSegment == 2);
    assert(!monitor.resetButton.enabled && !cs_debug_take_controls(&sync, &quarters));
    toggle.state = NSControlStateValueOff;
    [toggle sendAction:toggle.action to:toggle.target];
    assert(monitor.resetButton.enabled && hasLabel(@"Off"));
    for (NSInteger i = 0; i < rates.segmentCount; i++) {
        rates.selectedSegment = i;
        [rates sendAction:rates.action to:rates.target];
        assert(cs_debug_take_controls(&sync, &quarters) && !sync && quarters == (1u << i));
        assert(!cs_debug_take_controls(&sync, &quarters));
    }
    [panel close];
    cs_debug_show("Test", "unavailable adapter", "Metal", 640, 360, 640, 360);
    assert(monitor.resetButton.enabled && hasLabel(@"Off"));
    [monitor.resetButton performClick:nil];
    assert(cs_debug_take_controls(&sync, &quarters) && sync && quarters == 4);
    assert(!monitor.resetButton.enabled && hasLabel(@"On"));
    assert(cs_debug_configure(false));
    for (NSControl *view in monitor.subviews)
        if ([view isKindOfClass:NSSwitch.class]) assert(!view.enabled);
}

int main(void) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        [NSApp finishLaunching];
        [[GraphProbe new] check];
        assert(isnan(deviceLoad(@"unavailable adapter")));
        assert(cs_debug_configure(true));
        cs_debug_show("Test", "unavailable adapter", "Metal", 640, 360, 640, 360);
        NSPanel *first = panel;
        cs_debug_show("Test", "unavailable adapter", "Metal", 640, 360, 640, 360);
        assert(first == panel && panel.visible);
        checkControls();
        cs_debug_presented(640, 360, 1280, 720);
        [NSRunLoop.mainRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:1.3]];
        assert(hasLabel(@"640 × 360 → 1280 × 720") && hasLabel(@"N/A"));
        [monitor apply:(Counters){100, 50, 512, 12, 3}];
        [monitor apply:(Counters){102, 53, 1536, 33, 4}];
        assert(hasLabel(@"150.0%") && hasLabel(@"1.50 GiB") && hasLabel(@"33%"));
        [NSRunLoop.mainRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:1.1]];
        assert(hasLabel(@"0.0"));
        cs_debug_close();
        assert(!panel && !monitor);
        cs_debug_show("New engine", "Test", "Metal", 800, 600, 800, 600);
        assert(panel != first && hasLabel(@"New engine"));
        cs_debug_close();
    }
}
