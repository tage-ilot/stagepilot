// Gliding lyrics for a ProPresenter stage screen: a transparent Syphon video source that draws the lyric boxes of a person's own stage layout and
// moves every word from its place in the "next" box to its place in the "current" box. ProPresenter draws everything else of the layout.
//
// 1920 x 1080 from the first picture on: ProPresenter takes every source for 16:9 until the first picture is there and never looks again.
// 29.97 pictures a second while something moves, about 10 while it stands. Premultiplied alpha.
//
// stdin: one JSON object per line (see README.md). Ends when stdin ends; before that it puts the person's own layout back.
#import "text.h"
#import <Metal/Metal.h>
#import <QuartzCore/QuartzCore.h>
#import "SyphonServerBase.h"
#import "SyphonSubclassing.h"

static const CGFloat W = 1920, H = 1080;
static const double SHORTEST = 0.35;     // no move is faster than this
static double seconds = 1.0;

// ---- the way back ---------------------------------------------------------------------------------------------------------------------

// StagePilot tells which addresses put the person's layout back. If StagePilot itself stops, this helper asks for them. All of it runs on a
// queue of its own, so it also works while drawing is stuck.
static dispatch_queue_t way;
static NSArray<NSURL *> *back;          // only on `way`
static double heard = 1e18;             // only on `way`

/// Only ProPresenter on this Mac, and only the request that selects a stage layout.
static NSURL *wayBack(id x) {
    NSURL *u = [x isKindOfClass:NSString.class] ? [NSURL URLWithString:x] : nil;
    BOOL here = [u.host isEqual:@"127.0.0.1"] || [u.host isEqual:@"::1"] || [u.host isEqual:@"[::1]"];
    return here && [u.scheme isEqual:@"http"] && !u.user && [u.path hasPrefix:@"/v1/stage/screen/"] ? u : nil;
}

@interface NoRedirect : NSObject <NSURLSessionTaskDelegate>
@end
@implementation NoRedirect
- (void)URLSession:(NSURLSession *)s task:(NSURLSessionTask *)t willPerformHTTPRedirection:(NSHTTPURLResponse *)r newRequest:(NSURLRequest *)q completionHandler:(void (^)(NSURLRequest *))done { done(nil); }
@end

/// On `way`. Asks for every screen at once; what ProPresenter did not accept is asked for again, for at most `patience` seconds and, as long as
/// StagePilot stays silent, with every later look at the clock.
static void putBack(const char *why, double patience) {
    static NSURLSession *web;
    if (!back.count) return;
    if (!web) {
        NSURLSessionConfiguration *c = NSURLSessionConfiguration.ephemeralSessionConfiguration;
        c.connectionProxyDictionary = @{};
        c.requestCachePolicy = NSURLRequestReloadIgnoringCacheData;
        c.timeoutIntervalForRequest = 1;
        c.timeoutIntervalForResource = 2;
        web = [NSURLSession sessionWithConfiguration:c delegate:[NoRedirect new] delegateQueue:nil];
    }
    double until = CACurrentMediaTime() + patience;
    for (;;) {
        NSMutableArray *left = [back mutableCopy];       // until ProPresenter has said yes
        dispatch_group_t all = dispatch_group_create();
        for (NSURL *u in back) {
            dispatch_group_enter(all);
            [[web dataTaskWithURL:u completionHandler:^(NSData *d, NSURLResponse *r, NSError *e) {
                NSInteger code = [r isKindOfClass:NSHTTPURLResponse.class] ? ((NSHTTPURLResponse *)r).statusCode : 0;
                if (code >= 200 && code <= 299) @synchronized (left) { [left removeObject:u]; }
                dispatch_group_leave(all);
            }] resume];
        }
        dispatch_group_wait(all, dispatch_time(DISPATCH_TIME_NOW, 3 * NSEC_PER_SEC));
        @synchronized (left) { back = [left copy]; }
        if (!back.count || CACurrentMediaTime() > until) break;
        usleep(100000);
    }
    fprintf(stderr, "normal layout %s by the helper: %s\n", back.count ? "not yet put back" : "put back", why);
    fflush(stderr);
}
static _Noreturn void leave(const char *why, int code) {
    dispatch_sync(way, ^{ putBack(why, 10); });      // also waits for one that is already on its way
    exit(code);
}

// ---- small things ---------------------------------------------------------------------------------------------------------------------

static CGFloat clampf(CGFloat v, CGFloat a, CGFloat b) { return MIN(b, MAX(a, v)); }
static CGFloat mix(CGFloat a, CGFloat b, CGFloat t) { return a + (b - a) * t; }
static NSDictionary *dict(id x) { return [x isKindOfClass:NSDictionary.class] ? x : nil; }
static NSArray *list(id x) { return [x isKindOfClass:NSArray.class] ? x : nil; }

// Words drawn once into a picture whose left end of the baseline is the layer's anchor.
static CALayer *picture(NSAttributedString *a, CGFloat size, Box *shade) {
    CTLineRef l = CTLineCreateWithAttributedString((CFAttributedStringRef)a);
    CGFloat up, down, side = ceil(size * 0.25 + (shade->shadow ? fabs(shade->shadowX) + shade->shadowBlur : 0));
    CGFloat wide = CTLineGetTypographicBounds(l, &up, &down, NULL), more = shade->shadow ? fabs(shade->shadowY) + shade->shadowBlur : 0;
    CGFloat low = ceil(down + size * 0.15 + more);
    size_t w = (size_t)(ceil(wide) + 2 * side), h = (size_t)(ceil(up + size * 0.25 + more) + low);
    CGColorSpaceRef c = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    CGContextRef g = CGBitmapContextCreate(NULL, w, h, 8, 0, c, kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Host);
    CGColorSpaceRelease(c);
    CALayer *t = [CALayer layer];
    if (g) {
        CGContextSetShouldSmoothFonts(g, false);
        if (shade->shadow) CGContextSetShadowWithColor(g, CGSizeMake(shade->shadowX, -shade->shadowY), shade->shadowBlur, shade->shadow.CGColor);
        CGContextSetTextPosition(g, side, low);
        CTLineDraw(l, g);
        CGImageRef i = CGBitmapContextCreateImage(g);
        t.contents = (__bridge_transfer id)i;
        CGContextRelease(g);
    }
    CFRelease(l);
    t.bounds = CGRectMake(0, 0, w, h);
    t.anchorPoint = CGPointMake(side / w, low / h);
    t.minificationFilter = kCAFilterTrilinear;
    t.allowsEdgeAntialiasing = YES;
    return t;
}

// A chord as ProPresenter draws it: the note in full size, what follows half as big and raised ("F^sus4", "Am^7"), a bass note in full size again.
// The slash before the bass note belongs to the small part when there is one ("C^2/^E", but "C/E").
static NSAttributedString *chordText(NSString *name, Box *b, CGFloat size) {
    NSMutableDictionary *big = [[b attributes:size] mutableCopy];
    big[NSForegroundColorAttributeName] = b->chordInk;
    [big removeObjectsForKeys:@[ NSKernAttributeName, NSStrokeWidthAttributeName, NSStrokeColorAttributeName, NSUnderlineStyleAttributeName ]];
    NSMutableDictionary *small = [big mutableCopy];
    small[NSFontAttributeName] = [NSFont fontWithDescriptor:b->font.fontDescriptor size:size / 2] ?: b->font;
    small[NSBaselineOffsetAttributeName] = @(size * 0.42);
    small[(NSString *)kCTBaselineOffsetAttributeName] = @(size * 0.42);
    static NSRegularExpression *form;
    if (!form) form = [NSRegularExpression regularExpressionWithPattern:@"^([A-G][#b\u266f\u266d]?(?:m(?!aj))?|[#b\u266f\u266d]?[1-7]|[#b\u266f\u266d]?[ivIV]+|(?:Do|Re|Mi|Fa|Sol|La|Si|Ti)[#b\u266f\u266d]?)([^/]+/?)?(.*)$" options:0 error:nil];
    NSTextCheckingResult *m = [form firstMatchInString:name options:0 range:NSMakeRange(0, name.length)];
    if (!m) return [[NSAttributedString alloc] initWithString:name attributes:big];
    NSMutableAttributedString *o = [NSMutableAttributedString new];
    for (NSUInteger i = 1; i <= 3; i++) {
        NSRange r = [m rangeAtIndex:i];
        if (r.location != NSNotFound && r.length) [o appendAttributedString:[[NSAttributedString alloc] initWithString:[name substringWithRange:r] attributes:i == 2 ? small : big]];
    }
    return o;
}

/// One word: where it stands and how big it is in the current box (0) and in the next box (1), and its picture in both styles.
@interface Piece : NSObject {
  @public
    CALayer *now, *then;
    CGFloat x0, y0, s0, w0, x1, y1, s1, w1;
    BOOL same;                       // both pictures have the same letters: one lies under the other, so the word never gets thinner on its way
    BOOL block;                      // the rows differ in the two boxes: each setting keeps its rows, and they change over in the middle
}
@end
@implementation Piece
@end

/// One chord. It goes with its word; `x0`, `y0` is where it stands over the current line, `x1`, `y1` over the next one (when that box shows chords).
@interface Mark : NSObject {
  @public
    CALayer *now, *then;
    CGFloat w, x0, y0, small, x1, y1, dx;
    Piece *word;
    NSInteger row;
    BOOL has1;
}
@end
@implementation Mark
@end

@interface Line : NSObject {
  @public
    NSDictionary *slide;
    CALayer *box;
    CGFloat lit;
    double off;
    NSInteger n, rows;
    NSMutableArray<Piece *> *pieces;
    NSMutableArray<Mark *> *marks;
}
@end
@implementation Line
@end

@interface SyphonServerConnectionManager : NSObject
+ (void)setStagePilotClientsFile:(NSString *)path;
@end
@interface Source : SyphonServerBase
@end
@implementation Source
@end

// ---- the stage -------------------------------------------------------------------------------------------------------------------------

// The song is one strip of lines; `pos` is the place on it that stands in the current box. A move runs from where the strip is, with the speed it
// has, to the new place (the smoothest such curve, a polynomial of degree five), so a click in the middle of a move never jerks.
@interface Stage : NSObject {
    CALayer *root, *window;
    Box *current, *next, *chordsOnly;
    NSString *scene;
    CGVector step;                       // from the current box to the next one
    NSMutableDictionary<NSNumber *, Line *> *strip;
    NSMutableArray<Line *> *leaving;
    NSDictionary *state;
    NSArray *slides;
    NSInteger at;
    double began, entered, darkAt, changed, takes, c[6], last, worst;
    CGFloat pos, leavingPos, dark, darkFrom;
    BOOL moving, wantDark, dirty, framePending;
    NSInteger publishedAt;
    double publishedLast;
    NSString *publishedSong;
    NSUInteger drawn, tick;
    Source *source;
    CARenderer *renderer;
    id<MTLDevice> device;
    id<MTLCommandQueue> queue;
    id<MTLTexture> paper, texture;
    IOSurfaceRef surface;
}
@end

@implementation Stage
- (instancetype)initWithSource:(Source *)s {
    self = [super init];
    source = s;
    strip = [NSMutableDictionary dictionary];
    leaving = [NSMutableArray array];
    device = MTLCreateSystemDefaultDevice();
    queue = [device newCommandQueue];
    entered = darkAt = changed = -99;
    takes = 1;
    root = [CALayer layer];
    root.frame = CGRectMake(0, 0, W, H);
    window = [CALayer layer];
    window.masksToBounds = YES;
    [root addSublayer:window];
    // Before the first words: a renderer that gets its layers later draws an empty first picture.
    [self paperFor:s ? MTLStorageModePrivate : device.hasUnifiedMemory ? MTLStorageModeShared : MTLStorageModeManaged];
    return self;
}
// A picture that is not followed by the next one is not a picture ProPresenter can be showing in time: standing still also draws ten a second.
- (int)watched { return publishedSong != nil && CACurrentMediaTime() - publishedLast < 0.5 && source.hasClients; }
- (NSInteger)at { return publishedAt; }
- (NSString *)song { return publishedSong ?: @"-"; }

- (void)forget {
    for (Line *l in strip.allValues) [l->box removeFromSuperlayer];
    for (Line *l in leaving) [l->box removeFromSuperlayer];
    [strip removeAllObjects];
    [leaving removeAllObjects];
}

/// The lyric boxes of the person's layout. NO when there is no current box to draw in.
- (BOOL)setScene:(NSDictionary *)s {
    NSArray *frame = list(s[@"frame"]);
    if (frame.count != 4 || !([frame[2] doubleValue] > 1)) return NO;
    CGFloat k = W / [frame[2] doubleValue];
    Box *a = nil, *b = nil, *ring = nil;
    for (NSDictionary *d in list(s[@"boxes"])) {
        Box *x = [Box from:d scale:k dx:[frame[0] doubleValue] dy:[frame[1] doubleValue]];
        if (!x) continue;
        if (x->next) b = b ?: x;
        else if (!x->seesText && x->chords) ring = ring ?: x;
        else a = a ?: x;
    }
    if (!a) return NO;
    current = a;
    next = b;
    chordsOnly = ring;
    scene = [s[@"id"] description];
    CGRect all = a->r;
    if (b) all = CGRectUnion(all, b->r);
    if (ring) all = CGRectUnion(all, ring->r);
    all = CGRectIntersection(CGRectIntegral(all), CGRectMake(0, 0, W, H));
    if (CGRectIsEmpty(all)) return NO;
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    window.frame = CGRectMake(all.origin.x, H - CGRectGetMaxY(all), all.size.width, all.size.height);
    window.bounds = window.frame;        // so the places inside are the ones of the whole picture
    step = b ? CGVectorMake(CGRectGetMidX(b->r) - CGRectGetMidX(a->r), CGRectGetMidY(b->r) - CGRectGetMidY(a->r)) : CGVectorMake(0, a->r.size.height * 0.35);
    if (fabs(step.dx) + fabs(step.dy) < 1) step = CGVectorMake(0, a->r.size.height * 0.35);
    [self forget];
    moving = NO;
    pos = at;
    dirty = YES;
    if (state) [self ready:at most:6];
    [CATransaction commit];
    return YES;
}

- (CALayer *)word:(NSString *)s in:(Box *)b size:(CGFloat)size { return picture([[NSAttributedString alloc] initWithString:s attributes:[b attributes:size]], size, b); }

- (Line *)make:(NSDictionary *)slide {
    Line *l = [Line new];
    l->slide = slide;
    l->lit = 1;
    l->rows = 1;
    l->pieces = [NSMutableArray array];
    l->marks = [NSMutableArray array];
    l->box = [CALayer layer];
    l->box.hidden = YES;
    NSString *text = [slide[@"text"] isKindOfClass:NSString.class] ? slide[@"text"] : @"";
    NSArray *chords = list(slide[@"chords"]);
    BOOL words = !isBlank(text), ring = chords.count > 0;
    Setting *a = words ? setWords(current, text, ring, nil) : nil, *b = words && next ? setWords(next, text, ring, nil) : nil;
    if (b && !sameRows(a, b)) {      // the same rows in both boxes, when that costs at most a quarter of the size: then a line stays a line on its way
        Setting *like = setWords(next, text, ring, a);
        if (sameRows(a, like) && like->size >= b->size * 0.75) b = like;
    }
    NSArray<Word *> *aw = a ? a->words : @[], *bw = b ? b->words : @[];
    if (a) l->rows = a->rows;
    BOOL face = next && [current->font.fontName isEqual:next->font.fontName] && current->caps == next->caps;
    void (^add)(Word *, Word *, CGRect, CGRect, CGFloat) = ^(Word *x, Word *y, CGRect here, CGRect there, CGFloat k) {
        Piece *p = [Piece new];
        if (x) { p->x0 = x->x; p->y0 = x->y; p->s0 = a->size; p->w0 = x->w; }
        if (y) { p->x1 = y->x; p->y1 = y->y; p->s1 = b->size; p->w1 = y->w; }
        if (!y && !b) { p->x1 = p->x0 + self->step.dx; p->y1 = p->y0 + self->step.dy; p->s1 = p->s0; p->w1 = p->w0; }
        else {                       // around the middle of its own rows; only the new ones grow
            CGFloat cx0 = CGRectGetMidX(here), cy0 = CGRectGetMidY(here), cx1 = CGRectGetMidX(there), cy1 = CGRectGetMidY(there);
            if (!y) { p->x1 = cx1 + (p->x0 - cx0) * k; p->y1 = cy1 + (p->y0 - cy0) * k; p->s1 = p->s0 * k; p->w1 = p->w0 * k; p->block = YES; }
            if (!x) { p->x0 = cx0 + p->x1 - cx1; p->y0 = cy0 + p->y1 - cy1; p->s0 = p->s1; p->w0 = p->w1; p->block = YES; }
        }
        if (y && self->next->seesText) { p->then = [self word:y->s in:self->next size:b->size]; [l->box addSublayer:p->then]; }
        if (x) { p->now = [self word:x->s in:self->current size:a->size]; [l->box addSublayer:p->now]; }
        p->same = face;
        [l->pieces addObject:p];
    };
    if (!b) for (Word *x in aw) add(x, nil, CGRectNull, CGRectNull, 1);
    else if (sameRows(a, b)) for (NSUInteger i = 0; i < aw.count; i++) add(aw[i], bw[i], CGRectNull, CGRectNull, 1);
    else {
        CGRect here = inkOf(a), there = inkOf(b);
        CGFloat k = clampf(b->size / a->size, 0.5, 1.5);
        for (Word *x in aw) add(x, nil, here, there, k);
        for (Word *y in bw) add(nil, y, here, there, k);
    }

    // Chords. A box that shows only chords gives their height, size and colour; they stand over the words that are really seen.
    Box *over = chordsOnly ?: current->chords ? current : nil;
    Setting *o = over && ring ? setWords(over, words ? text : @"X", YES, nil) : nil, *u = next && next->chords && ring ? (words ? b : setWords(next, @"X", YES, nil)) : nil;
    NSUInteger i = 0;
    for (NSArray *chord in chords) {
        if (!o && !u) break;
        if (!list(chord) || chord.count < 2) continue;
        Mark *m = [Mark new];
        m->small = 1;
        NSUInteger place = [chord[0] unsignedIntegerValue];
        NSString *name = [chord[1] description];
        CGFloat x = 0;
        NSInteger row = 0;
        if (o) {
            NSAttributedString *t = chordText(name, over, o->size);
            m->now = picture(t, o->size, over);
            m->w = [t size].width;
            if (words) {
                Setting *under = a->rows == o->rows ? a : o;
                [under at:place x:&x row:&row];
                NSUInteger best = 0;
                for (NSUInteger j = 0; j < aw.count; j++) if (a->map[aw[j]->at].unsignedIntegerValue <= place) best = j;
                m->word = aw.count ? l->pieces[best] : nil;
            } else {
                CGFloat gap = MIN(current->r.size.width * 0.16, current->r.size.width * 0.89 / chords.count);
                x = CGRectGetMidX(current->r) + (i - (chords.count - 1) / 2.0) * gap - m->w / 2;
            }
            m->x0 = x;
            m->row = row;
            m->y0 = o->rowChord[(NSUInteger)clampf(row, 0, o->rows - 1)].doubleValue;
        }
        if (u) {
            NSAttributedString *t = chordText(name, next, u->size);
            m->then = picture(t, u->size, next);
            m->has1 = YES;
            [(words ? b : u) at:words ? place : 0 x:&x row:&row];
            CGFloat gap = MIN(next->r.size.width * 0.16, next->r.size.width * 0.89 / chords.count);
            if (!words) x = CGRectGetMidX(next->r) + (i - (chords.count - 1) / 2.0) * gap - [t size].width / 2;
            m->x1 = x;
            m->y1 = u->rowChord[(NSUInteger)clampf(row, 0, u->rows - 1)].doubleValue;
            if (!o) { m->x0 = m->x1 - step.dx; m->y0 = m->y1 - step.dy; }
            [l->box addSublayer:m->then];
        }
        if (m->now) [l->box addSublayer:m->now];
        [l->marks addObject:m];
        i++;
    }
    if (o) [self spread:l->marks size:o->size];
    [window addSublayer:l->box];
    return l;
}

// Chords never stand on each other and never outside: push to the right first, then back from the right edge; too many get smaller.
- (void)spread:(NSArray<Mark *> *)all size:(CGFloat)size {
    NSMutableDictionary<NSNumber *, NSMutableArray<Mark *> *> *rows = [NSMutableDictionary dictionary];
    for (Mark *m in all) { NSMutableArray *r = rows[@(m->row)] ?: (rows[@(m->row)] = [NSMutableArray array]); [r addObject:m]; }
    CGFloat left = MAX(10, current->r.origin.x + 10), right = MIN(W - 10, CGRectGetMaxX(current->r) - 10), gap = size * 0.28;
    for (NSArray<Mark *> *r in rows.allValues) {
        CGFloat total = gap * (r.count - 1.0), free = left, limit = right;
        for (Mark *m in r) total += m->w;
        CGFloat k = MIN(1, (right - left) / MAX(1, total));
        for (Mark *m in r) { m->small = k; CGFloat was = m->x0; m->x0 = MAX(free, was); free = m->x0 + (m->w + gap) * k; m->dx = m->x0 - was; }
        for (NSUInteger i = r.count; i-- > 0;) { Mark *m = r[i]; CGFloat x = MIN(m->x0, limit - m->w * k); m->dx += x - m->x0; m->x0 = x; limit = x - gap * k; }
    }
}

- (void)put:(CALayer *)t x:(CGFloat)x y:(CGFloat)y wide:(CGFloat)kx high:(CGFloat)ky { t.position = CGPointMake(x, H - y); t.affineTransform = CGAffineTransformMakeScale(kx, ky); }

- (void)place:(Line *)l slot:(CGFloat)slot light:(CGFloat)light {
    CGFloat near = clampf(1 - slot, 0, 1);
    CGFloat seen = light * (slot < 0 ? clampf(1 + slot * 1.8, 0, 1) : clampf(2 - slot, 0, 1)) * (next ? 1 : clampf(near * 2 - 0.5, 0, 1));
    if (l->n == at || slot < 0.5) seen *= 1 - dark;          // cleared: the line that was being sung goes, the next one stays
    l->box.hidden = seen <= 0.002;
    if (l->box.hidden) return;
    l->box.opacity = (float)seen;
    CGFloat far = slot < 0 ? slot : slot > 1 ? slot - 1 : 0, mx = far * step.dx, my = far * step.dy;
    CGFloat o0 = current->opacity, o1 = next ? next->opacity : 1;
    for (Piece *p in l->pieces) {
        CGFloat x = mix(p->x1, p->x0, near) + mx, y = mix(p->y1, p->y0, near) + my, s = mix(p->s1, p->s0, near), w = mix(p->w1, p->w0, near);
        // A word has one width at a time, so the letters of two different fonts lie on each other while one changes into the other.
        CGFloat over = clampf((near - 0.3) / 0.25, 0, 1);
        if (p->now) {
            [self put:p->now x:x y:y wide:w / MAX(1, p->w0) high:s / p->s0];
            p->now.opacity = (float)(o0 * (p->block ? over : near));
        }
        // The old colour lies under the new one on the way and is gone when the line has arrived.
        if (p->then) {
            [self put:p->then x:x y:y wide:w / MAX(1, p->w1) high:s / p->s1];
            p->then.opacity = (float)(o1 * (p->block ? 1 - over : p->same ? MIN(1, (1 - near) * 6) : 1 - near));
            p->then.hidden = near >= 1;
        }
    }
    for (Mark *m in l->marks) {
        CGFloat x, y, size = m->small;
        if (m->has1) { x = mix(m->x1, m->x0, near) + mx; y = mix(m->y1, m->y0, near) + my; }
        else if (m->word) {                                   // with its word, at the same height over it
            Piece *p = m->word;
            CGFloat k = mix(p->s1, p->s0, near) / p->s0, high = l->rows > 1 ? k : 1;      // several rows come closer together: so do their chords
            x = mix(p->x1, p->x0, near) + (m->x0 - m->dx - p->x0) * k + m->dx * near + mx;
            y = mix(p->y1, p->y0, near) + (m->y0 - p->y0) * high + my;
            size *= high;
        } else { x = m->x0 + step.dx * (1 - near) + mx; y = m->y0 + step.dy * (1 - near) + my; }
        if (m->now) { [self put:m->now x:x y:y wide:size high:size]; m->now.opacity = (float)(o0 * (m->has1 ? near : slot < 0 ? 1 : l->rows > 1 ? clampf((near - 0.6) / 0.35, 0, 1) : clampf(near * 4, 0, 1))); }
        if (m->then) { [self put:m->then x:x y:y wide:1 high:1]; m->then.opacity = (float)(o1 * (1 - near)); }
    }
}

// Draws the words of the lines around a place, so that nothing has to be drawn when the slide changes. At most `most` new ones per call.
- (void)ready:(NSInteger)around most:(int)most {
    static const int near[] = { 0, 1, 2, -1, 3, -2 };
    if (!current) return;
    for (int j = 0; j < 6 && most > 0; j++) {
        NSInteger n = around + near[j];
        if (n < 0 || n >= (NSInteger)slides.count || strip[@(n)]) continue;
        Line *l = [self make:slides[(NSUInteger)n]];
        l->n = n;
        strip[@(n)] = l;
        most--;
    }
}
- (void)drop {
    for (NSNumber *n in strip.allKeys)
        if (labs(n.integerValue - at) > 6) { [strip[n]->box removeFromSuperlayer]; [strip removeObjectForKey:n]; }
}

/// The move to a place. Quick changes get a quick move: a slow glide must never leave the singers a line behind.
- (void)path:(double)now to:(CGFloat)goal {
    double T = clampf(now - changed, MIN(SHORTEST, seconds), seconds), p = pos, v = 0, a = 0;
    changed = now;
    if (moving) {
        double s = MIN(takes, now - began);
        p = v = a = 0;
        for (int i = 5; i >= 0; i--) p = p * s + c[i];
        for (int i = 5; i >= 1; i--) v = v * s + i * c[i];
        for (int i = 5; i >= 2; i--) a = a * s + i * (i - 1) * c[i];
    } else { drawn = 0; worst = 0; last = 0; }
    double d = goal - (p + v * T + a * T * T / 2), e = -(v + a * T), f = -a;
    c[0] = p;
    c[1] = v;
    c[2] = a / 2;
    c[3] = (10 * d - 4 * e * T + f * T * T / 2) / pow(T, 3);
    c[4] = (-15 * d + 7 * e * T - f * T * T) / pow(T, 4);
    c[5] = (6 * d - 3 * e * T + f * T * T / 2) / pow(T, 5);
    began = now;
    takes = T;
    moving = YES;
}

- (void)show:(NSDictionary *)s {
    NSArray *all = list(s[@"lines"]);
    NSInteger to = [s[@"at"] integerValue];
    double now = CACurrentMediaTime();
    if (!all || to < 0 || to >= (NSInteger)all.count) return;
    BOOL first = !state, same = !first && [state[@"song"] isEqual:s[@"song"]], off = [s[@"dark"] boolValue], wasOff = wantDark;
    if (same && ![slides isEqualToArray:all])
        for (NSNumber *n in strip.allKeys) {
            NSUInteger i = n.unsignedIntegerValue;
            if (i >= all.count || ![strip[n]->slide isEqual:all[i]]) { [strip[n]->box removeFromSuperlayer]; [strip removeObjectForKey:n]; }
        }
    state = s;
    slides = all;
    dirty = YES;
    if (off != wantDark) { darkFrom = dark; darkAt = now; wantDark = off; }
    if (first) { at = to; pos = to; [self ready:to most:6]; return; }
    if (same && to == at) { [self ready:at most:6]; return; }
    NSUInteger a = (NSUInteger)at, b = (NSUInteger)to;
    if (same && !moving && labs(to - at) > 1 && strip[@(at)] && a + 1 < all.count && b + 1 < all.count && [all[a] isEqual:all[b]] && [all[a + 1] isEqual:all[b + 1]] && wasOff == off) {
        for (Line *l in strip.allValues) [l->box removeFromSuperlayer];      // the same two lines at another place of the song: nothing to see
        [strip removeAllObjects];
        at = to;
        pos = to;
        [self ready:to most:6];
        return;
    }
    if (same && (labs(to - at) == 1 || (moving && labs(to - at) <= 3)) && fabs(to - pos) < 4) {   // a step on the strip, forward or back; a skip from standing does not roll past what it skips
        if (wasOff && !off) {                                                 // what was cleared finishes fading and does not come back
            Line *l = strip[@(at)];
            if (l) { l->lit = 1 - dark; l->off = now; }
            dark = darkFrom = 0;
            darkAt = -9;
        }
        at = to;
        [self drop];
        [self ready:to most:6];
        Line *goal = strip[@(to)];
        if (goal) { goal->lit = 1; goal->off = 0; }
        [self path:now to:to];
        return;
    }
    for (Line *l in leaving) [l->box removeFromSuperlayer];                   // somewhere else: the old lines fade out, the new ones rise into place
    [leaving removeAllObjects];
    if (!wasOff) [leaving addObjectsFromArray:strip.allValues];
    else for (Line *l in strip.allValues) { if (l->n == at) [l->box removeFromSuperlayer]; else [leaving addObject:l]; }
    leavingPos = pos;
    [strip removeAllObjects];
    moving = NO;
    at = to;
    pos = to - 1;
    dark = darkFrom = 0;
    darkAt = -9;
    wantDark = off;
    entered = now;
    [self ready:to most:6];
    for (Line *l in strip.allValues) if (l->n < to) l->lit = 0;               // the line before the new place was not sung: never show it
    [self path:now to:to];
}

- (void)frame {
    if (framePending) return;
    double t = CACurrentMediaTime();
    BOOL fading = t - darkAt < 0.3 || t - entered < 0.6;
    if (!moving && !fading && !dirty && tick++ % 3) { [self drop]; [self ready:at most:1]; return; }     // standing still: ten pictures a second are enough
    dirty = NO;
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    BOOL ended = NO;
    if (moving) {
        double s = MIN(takes, t - began), p = 0;
        for (int i = 5; i >= 0; i--) p = p * s + c[i];
        pos = p;
        drawn++;
        if (last > 0) worst = MAX(worst, t - last);
        last = t;
        if (s >= takes) { pos = at; moving = NO; ended = YES; for (Line *l in strip.allValues) { l->lit = 1; l->off = 0; } }
    }
    CGFloat e = clampf((t - darkAt) / 0.25, 0, 1);
    dark = mix(darkFrom, wantDark ? 1 : 0, e * e * (3 - 2 * e));
    [self draw:t];
    [CATransaction commit];
    [self publish];
    if (ended) fprintf(stderr, "glide %lu frames in %.2f s, longest gap %.0f ms, watched %d\n", (unsigned long)drawn, takes, worst * 1000, source.hasClients);
}
- (void)draw:(double)t {
    CGFloat in = clampf((t - entered - 0.12) / 0.3, 0, 1), out = 1 - clampf((t - entered) / 0.18, 0, 1);
    for (Line *l in strip.allValues) [self place:l slot:l->n - pos light:l->lit * in * (l->off > 0 ? 1 - clampf((t - l->off) / 0.2, 0, 1) : 1)];
    for (Line *l in leaving) [self place:l slot:l->n - leavingPos light:out];
    if (out <= 0 && leaving.count) { for (Line *l in leaving) [l->box removeFromSuperlayer]; [leaving removeAllObjects]; }
}

- (void)paperFor:(NSUInteger)storage {
    MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatBGRA8Unorm width:(NSUInteger)W height:(NSUInteger)H mipmapped:NO];
    d.usage = MTLTextureUsageRenderTarget | MTLTextureUsageShaderRead;
    d.storageMode = storage;
    paper = [device newTextureWithDescriptor:d];
    CGColorSpaceRef s = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    renderer = [CARenderer rendererWithMTLTexture:paper options:@{ kCARendererColorSpace : (__bridge id)s, kCARendererMetalCommandQueue : queue }];
    CGColorSpaceRelease(s);
    renderer.layer = root;
    renderer.bounds = CGRectMake(0, 0, W, H);
}
- (id<MTLCommandBuffer>)paint {
    MTLRenderPassDescriptor *p = [MTLRenderPassDescriptor renderPassDescriptor];       // nothing behind the words
    p.colorAttachments[0].texture = paper;
    p.colorAttachments[0].loadAction = MTLLoadActionClear;
    p.colorAttachments[0].clearColor = MTLClearColorMake(0, 0, 0, 0);
    p.colorAttachments[0].storeAction = MTLStoreActionStore;
    id<MTLCommandBuffer> b = [queue commandBuffer];
    [[b renderCommandEncoderWithDescriptor:p] endEncoding];
    [b commit];
    [renderer beginFrameAtTime:CACurrentMediaTime() timeStamp:NULL];
    [renderer addUpdateRect:renderer.bounds];
    [renderer render];
    [renderer endFrame];
    return b;
}
- (void)publish {
    IOSurfaceRef now = [source newSurfaceForWidth:(size_t)W height:(size_t)H options:nil];
    if (!now) { dirty = YES; return; }
    if (now != surface || !texture) {
        if (surface) CFRelease(surface);
        surface = (IOSurfaceRef)CFRetain(now);
        MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatBGRA8Unorm width:(NSUInteger)W height:(NSUInteger)H mipmapped:NO];
        d.usage = MTLTextureUsageRenderTarget | MTLTextureUsageShaderRead;
        d.storageMode = device.hasUnifiedMemory ? MTLStorageModeShared : MTLStorageModeManaged;
        texture = [device newTextureWithDescriptor:d iosurface:surface plane:0];
    }
    CFRelease(now);
    if (!texture) { dirty = YES; return; }
    id<MTLCommandBuffer> cleared = [self paint];
    id<MTLCommandBuffer> done = [queue commandBuffer];                                  // whole pictures only
    id<MTLBlitCommandEncoder> copy = [done blitCommandEncoder];
    [copy copyFromTexture:paper sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0, 0, 0) sourceSize:MTLSizeMake((NSUInteger)W, (NSUInteger)H, 1) toTexture:texture destinationSlice:0 destinationLevel:0 destinationOrigin:MTLOriginMake(0, 0, 0)];
    [copy endEncoding];
    framePending = YES;
    NSInteger rendered = at;
    NSString *song = state[@"song"] ?: @"-";
    [done addCompletedHandler:^(id<MTLCommandBuffer> command) {
        dispatch_async(dispatch_get_main_queue(), ^{
            self->framePending = NO;
            if (command.status == MTLCommandBufferStatusCompleted && cleared.status == MTLCommandBufferStatusCompleted) {
                [self->source publish];
                self->publishedLast = CACurrentMediaTime();
                self->publishedAt = rendered;
                self->publishedSong = song;
            } else {
                self->publishedSong = nil;
                self->dirty = YES;
            }
        });
    }];
    [done commit];
}

/// One still: the strip at a place, over a colour. For tests, without Syphon.
- (BOOL)still:(NSDictionary *)d to:(NSString *)path {
    if (![self setScene:dict(d[@"scene"])]) return NO;
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    [self show:dict(d[@"state"])];
    if (d[@"pos"]) { pos = [d[@"pos"] doubleValue]; for (NSInteger i = (NSInteger)floor(pos); i <= (NSInteger)floor(pos) + 2; i++) [self ready:i most:6]; }
    dark = [d[@"dark"] doubleValue];
    [self draw:CACurrentMediaTime()];
    [CATransaction commit];
    [CATransaction flush];
    [self paint];
    id<MTLCommandBuffer> b = [queue commandBuffer];
    if (paper.storageMode == MTLStorageModeManaged) { id<MTLBlitCommandEncoder> e = [b blitCommandEncoder]; [e synchronizeResource:paper]; [e endEncoding]; }
    [b commit];
    [b waitUntilCompleted];
    size_t row = (size_t)W * 4;
    NSMutableData *raw = [NSMutableData dataWithLength:row * (size_t)H], *up = [NSMutableData dataWithLength:raw.length];
    [paper getBytes:raw.mutableBytes bytesPerRow:row fromRegion:MTLRegionMake2D(0, 0, (NSUInteger)W, (NSUInteger)H) mipmapLevel:0];
    for (size_t y = 0; y < (size_t)H; y++) memcpy((char *)up.mutableBytes + y * row, (char *)raw.mutableBytes + ((size_t)H - 1 - y) * row, row);      // stored bottom up, as Syphon wants it
    CGColorSpaceRef s = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    CGContextRef g = CGBitmapContextCreate(up.mutableBytes, (size_t)W, (size_t)H, 8, row, s, kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little), o = CGBitmapContextCreate(NULL, (size_t)W, (size_t)H, 8, 0, s, kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little);
    NSArray *under = list(d[@"background"]);
    if (under.count == 3) { CGContextSetRGBFillColor(o, [under[0] doubleValue], [under[1] doubleValue], [under[2] doubleValue], 1); CGContextFillRect(o, CGRectMake(0, 0, W, H)); }
    CGImageRef i = CGBitmapContextCreateImage(g);
    CGContextDrawImage(o, CGRectMake(0, 0, W, H), i);
    CGImageRelease(i);
    i = CGBitmapContextCreateImage(o);
    NSData *png = [[[NSBitmapImageRep alloc] initWithCGImage:i] representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
    CGImageRelease(i);
    CGContextRelease(g);
    CGContextRelease(o);
    CGColorSpaceRelease(s);
    return [png writeToFile:path atomically:YES];
}
@end

// ---- main -----------------------------------------------------------------------------------------------------------------------------

static NSString *option(int argc, char **argv, const char *name) {
    for (int i = 1; i + 1 < argc; i++) if (!strcmp(argv[i], name)) return [NSString stringWithUTF8String:argv[i + 1]];
    return nil;
}

int main(int argc, char **argv) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited];
        NSString *in = option(argc, argv, "--render");
        if (in) {
            NSData *d = [NSData dataWithContentsOfFile:in];
            NSDictionary *s = d ? dict([NSJSONSerialization JSONObjectWithData:d options:0 error:nil]) : nil;
            return argc > 3 && s && [[[Stage alloc] initWithSource:nil] still:s to:[NSString stringWithUTF8String:argv[argc - 1]]] ? 0 : 4;
        }
        NSString *folder = option(argc, argv, "--state");
        if (!folder) { fprintf(stderr, "usage: stagepilot-stage --state DIR [--name SOURCE] | --render IN.json OUT.png\n"); return 2; }
        [NSFileManager.defaultManager createDirectoryAtPath:folder withIntermediateDirectories:YES attributes:nil error:nil];
        id<NSObject> awake = [NSProcessInfo.processInfo beginActivityWithOptions:NSActivityUserInitiatedAllowingIdleSystemSleep | NSActivityLatencyCritical reason:@"stage lyrics"];
        (void)awake;

        // One identity for ever and the list of who is connected: after a restart ProPresenter's connection just goes on.
        NSString *note = [folder stringByAppendingPathComponent:@"source.identity"], *identity = [NSString stringWithContentsOfFile:note encoding:NSUTF8StringEncoding error:nil];
        if (!identity.length) {
            identity = [@"info.v002.Syphon." stringByAppendingString:NSUUID.UUID.UUIDString];
            [identity writeToFile:note atomically:YES encoding:NSUTF8StringEncoding error:nil];
        }
        [SyphonServerConnectionManager setStagePilotClientsFile:[folder stringByAppendingPathComponent:@"source.clients"]];
        Source *source = [[Source alloc] initWithName:option(argc, argv, "--name") ?: @"StagePilot Stage Lyrics" options:@{ @"StagePilotIdentity" : identity }];
        if (!source) { fprintf(stderr, "the source could not start\n"); return 3; }
        Stage *stage = [[Stage alloc] initWithSource:source];

        way = dispatch_queue_create("way back", DISPATCH_QUEUE_SERIAL);
        signal(SIGPIPE, SIG_IGN);
        signal(SIGTERM, SIG_IGN);
        dispatch_source_t end = dispatch_source_create(DISPATCH_SOURCE_TYPE_SIGNAL, SIGTERM, 0, way);
        dispatch_source_set_event_handler(end, ^{ putBack("asked to stop", 10); exit(0); });
        dispatch_resume(end);

        dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
            char *row = NULL;
            size_t room = 0;
            ssize_t n;
            while ((n = getline(&row, &room, stdin)) > 0) {
                @autoreleasepool {
                    NSDictionary *s = dict([NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:row length:(NSUInteger)n] options:0 error:nil]);
                    if (!s) continue;
                    if (list(s[@"back"])) {
                        NSMutableArray *urls = [NSMutableArray array];
                        for (id x in s[@"back"]) { NSURL *u = wayBack(x); if (u) [urls addObject:u]; }
                        double now = CACurrentMediaTime();
                        dispatch_async(way, ^{ heard = now; back = urls; });
                    }
                    if (s[@"seconds"]) { double v = [s[@"seconds"] doubleValue]; dispatch_async(dispatch_get_main_queue(), ^{ seconds = isfinite(v) ? clampf(v, 0.5, 5) : 1.0; }); }
                    if (dict(s[@"scene"])) dispatch_async(dispatch_get_main_queue(), ^{ if (![stage setScene:s[@"scene"]]) { leave("no lyric box in the scene", 4); } });
                    if (list(s[@"lines"])) dispatch_async(dispatch_get_main_queue(), ^{ [CATransaction begin]; [CATransaction setDisableActions:YES]; [stage show:s]; [CATransaction commit]; });
                }
            }
            leave("StagePilot stopped", 0);
        });

        dispatch_source_t beat = dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0, 0, dispatch_get_main_queue());
        dispatch_source_set_timer(beat, DISPATCH_TIME_NOW, NSEC_PER_SEC * 1001 / 30000, 0);
        dispatch_source_set_event_handler(beat, ^{ @autoreleasepool { [stage frame]; } });
        dispatch_resume(beat);
        dispatch_source_t tell = dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0, 0, dispatch_get_main_queue());
        dispatch_source_set_timer(tell, DISPATCH_TIME_NOW, NSEC_PER_SEC / 5, NSEC_PER_SEC / 50);
        dispatch_source_set_event_handler(tell, ^{
            printf("watched %d at %ld %s\n", [stage watched], (long)[stage at], [stage song].UTF8String);
            fflush(stdout);
        });
        dispatch_resume(tell);
        dispatch_source_t look = dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0, 0, way);
        dispatch_source_set_timer(look, DISPATCH_TIME_NOW, NSEC_PER_SEC / 10, NSEC_PER_SEC / 50);
        dispatch_source_set_event_handler(look, ^{ @autoreleasepool { if (CACurrentMediaTime() - heard > 0.8) putBack("StagePilot does not answer", 0); } });
        dispatch_resume(look);
        [NSApp run];
    }
    return 0;
}
