#import <AppKit/AppKit.h>
#import <Sparkle/Sparkle.h>

@interface QuillUpdates : NSObject <SPUUserDriver>
@property(nonatomic, strong) SPUUpdater *updater;
@property(nonatomic, weak) NSWindow *window;
@property(nonatomic, strong) NSTitlebarAccessoryViewController *accessory;
@property(nonatomic, strong) NSButton *button;
@property(nonatomic, copy) void (^action)(void);
@end

@implementation QuillUpdates

+ (void)startWithWindow:(NSWindow *)window {
    static QuillUpdates *driver;
    driver = [QuillUpdates new];
    driver.window = window;
    driver.button = [NSButton buttonWithTitle:@"" target:driver action:@selector(activate:)];
    driver.button.controlSize = NSControlSizeSmall;
    driver.button.bezelStyle = NSBezelStyleAccessoryBarAction;
    driver.accessory = [NSTitlebarAccessoryViewController new];
    driver.accessory.layoutAttribute = NSLayoutAttributeRight;
    driver.accessory.view = driver.button;

    NSBundle *bundle = NSBundle.mainBundle;
    driver.updater = [[SPUUpdater alloc] initWithHostBundle:bundle applicationBundle:bundle
                                               userDriver:driver delegate:nil];
    NSError *error = nil;
    if (![driver.updater startUpdater:&error]) {
        NSLog(@"Cannot start updater: %@", error);
        return;
    }
    NSMenu *menu = [NSApp.mainMenu itemAtIndex:0].submenu;
    NSMenuItem *item = [menu insertItemWithTitle:@"Check for Updates…" action:@selector(check:)
                                  keyEquivalent:@"" atIndex:1];
    item.target = driver;
}

- (void)check:(id)sender {
    if (self.updater.canCheckForUpdates) [self.updater checkForUpdates];
}

- (void)show:(NSString *)title action:(void (^)(void))action {
    self.action = action;
    self.button.title = title;
    self.button.enabled = action != nil;
    if (![self.window.titlebarAccessoryViewControllers containsObject:self.accessory]) {
        [self.window addTitlebarAccessoryViewController:self.accessory];
    }
    [self.button sizeToFit];
}

- (void)activate:(id)sender {
    void (^action)(void) = self.action;
    self.action = nil;
    self.button.enabled = NO;
    if (action) action();
}

- (void)showUserInitiatedUpdateCheckWithCancellation:(void (^)(void))cancel {
    [self show:@"Checking…" action:nil];
}

- (void)showUpdateFoundWithAppcastItem:(SUAppcastItem *)item state:(SPUUserUpdateState *)state
                                reply:(void (^)(SPUUserUpdateChoice))reply {
    if (item.informationOnlyUpdate) {
        reply(SPUUserUpdateChoiceDismiss);
        return;
    }
    NSString *title = state.stage == SPUUserUpdateStageInstalling ? @"Relaunch" :
        [@"Update to " stringByAppendingString:item.displayVersionString];
    [self show:title action:^{ reply(SPUUserUpdateChoiceInstall); }];
}

- (void)showDownloadInitiatedWithCancellation:(void (^)(void))cancel {
    [self show:@"Downloading…" action:nil];
}

- (void)showDownloadDidStartExtractingUpdate {
    [self show:@"Preparing…" action:nil];
}

- (void)showReadyToInstallAndRelaunch:(void (^)(SPUUserUpdateChoice))reply {
    [self show:@"Relaunch" action:^{ reply(SPUUserUpdateChoiceInstall); }];
}

- (void)showInstallingUpdateWithApplicationTerminated:(BOOL)terminated
                         retryTerminatingApplication:(void (^)(void))retry {
    [self show:@"Relaunching…" action:nil];
}

- (void)showUpdateNotFoundWithError:(NSError *)error acknowledgement:(void (^)(void))done {
    [self show:@"Up to date" action:nil];
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 3 * NSEC_PER_SEC), dispatch_get_main_queue(), done);
}

- (void)showUpdaterError:(NSError *)error acknowledgement:(void (^)(void))done {
    NSLog(@"Update failed: %@", error);
    [self show:@"Update failed" action:nil];
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC), dispatch_get_main_queue(), done);
}

- (void)dismissUpdateInstallation {
    self.action = nil;
    NSUInteger index = [self.window.titlebarAccessoryViewControllers indexOfObjectIdenticalTo:self.accessory];
    if (index != NSNotFound) {
        [self.window removeTitlebarAccessoryViewControllerAtIndex:index];
    }
}

- (void)showUpdatePermissionRequest:(SPUUpdatePermissionRequest *)request
                             reply:(void (^)(SUUpdatePermissionResponse *))reply {
    reply([[SUUpdatePermissionResponse alloc] initWithAutomaticUpdateChecks:NO sendSystemProfile:NO]);
}

- (void)showUpdateInstalledAndRelaunched:(BOOL)relaunched acknowledgement:(void (^)(void))done { done(); }
- (void)showUpdateReleaseNotesWithDownloadData:(SPUDownloadData *)data {}
- (void)showUpdateReleaseNotesFailedToDownloadWithError:(NSError *)error {}
- (void)showDownloadDidReceiveExpectedContentLength:(uint64_t)length {}
- (void)showDownloadDidReceiveDataOfLength:(uint64_t)length {}
- (void)showExtractionReceivedProgress:(double)progress {}
@end
