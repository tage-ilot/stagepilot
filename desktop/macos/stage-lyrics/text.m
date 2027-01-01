#import "text.h"

// ProPresenter keeps this much free at each side of a text box, but not above words that it sizes itself (measured on 19.1, in units of the
// stage layout).
static const CGFloat PAD = 5;

@implementation Word
@end

BOOL isBlank(NSString *s) {
    static NSCharacterSet *ink;
    if (!ink) {
        NSMutableCharacterSet *m = [NSMutableCharacterSet whitespaceAndNewlineCharacterSet];
        [m addCharactersInRange:NSMakeRange(0x200b, 3)];
        [m addCharactersInRange:NSMakeRange(0x2060, 1)];
        [m addCharactersInRange:NSMakeRange(0xfeff, 1)];
        ink = [m invertedSet];
    }
    return [s rangeOfCharacterFromSet:ink].location == NSNotFound;
}

CGFloat widthOf(NSString *s, NSDictionary *attributes) {
    NSAttributedString *a = [[NSAttributedString alloc] initWithString:s attributes:attributes];
    CTLineRef l = CTLineCreateWithAttributedString((CFAttributedStringRef)a);
    CGFloat w = CTLineGetTypographicBounds(l, NULL, NULL, NULL);
    CFRelease(l);
    return w;
}

static NSDictionary *dict(id x) { return [x isKindOfClass:NSDictionary.class] ? x : nil; }
static NSColor *colour(id c) {
    if (![c isKindOfClass:NSArray.class] || [c count] < 3) return nil;
    return [NSColor colorWithSRGBRed:[c[0] doubleValue] green:[c[1] doubleValue] blue:[c[2] doubleValue] alpha:[c count] > 3 ? [c[3] doubleValue] : 1];
}
static NSTextAlignment aligned(int a) {
    switch (a) {
        case 0: return NSTextAlignmentLeft;
        case 1: return NSTextAlignmentRight;
        case 2: return NSTextAlignmentCenter;
        case 3: return NSTextAlignmentJustified;
        default: return NSTextAlignmentNatural;
    }
}

@implementation Box
+ (Box *)from:(NSDictionary *)d scale:(CGFloat)k dx:(CGFloat)dx dy:(CGFloat)dy {
    if (!dict(d)) return nil;
    Box *b = [Box new];
    b->next = [d[@"role"] isEqual:@"next"];
    b->r = CGRectMake(([d[@"x"] doubleValue] - dx) * k, ([d[@"y"] doubleValue] - dy) * k, [d[@"w"] doubleValue] * k, [d[@"h"] doubleValue] * k);
    if (!(b->r.size.width > 1) || !(b->r.size.height > 1)) return nil;
    b->scale = [d[@"scale"] intValue];
    NSArray *m = d[@"margins"];
    if (![m isKindOfClass:NSArray.class] || m.count != 4) m = @[ @0, @0, @0, @0 ];   // left, right, top, bottom
    b->in = NSEdgeInsetsMake(([m[2] doubleValue] + (b->scale >= 2 ? 0 : PAD)) * k, ([m[0] doubleValue] + PAD) * k, ([m[3] doubleValue] + PAD) * k, ([m[1] doubleValue] + PAD) * k);
    b->valign = [d[@"valign"] intValue];
    b->linkTransform = [d[@"link_transform"] intValue];
    b->caps = [d[@"caps"] intValue];
    b->opacity = d[@"opacity"] ? [d[@"opacity"] doubleValue] : 1;
    NSDictionary *c = dict(d[@"chords"]);
    b->chords = c != nil;
    b->chordInk = colour(c[@"color"]) ?: NSColor.whiteColor;
    b->notation = [c[@"notation"] intValue];

    // The style is the one of the words in the box (RTF). Only a box without any styled word falls back to its plain attributes.
    NSDictionary *look = nil;
    if ([d[@"rtf"] isKindOfClass:NSString.class]) {
        NSData *raw = [[NSData alloc] initWithBase64EncodedString:d[@"rtf"] options:NSDataBase64DecodingIgnoreUnknownCharacters];
        NSAttributedString *a = raw.length ? [[NSAttributedString alloc] initWithRTF:raw documentAttributes:nil] : nil;
        if (a.length) look = [a attributesAtIndex:0 effectiveRange:NULL];
    }
    NSDictionary *s = dict(d[@"style"]);
    NSFont *f = look[NSFontAttributeName];
    if (!f) {
        CGFloat z = [s[@"size"] doubleValue] ?: 42;
        NSString *name = [s[@"font"] isKindOfClass:NSString.class] ? s[@"font"] : @"Helvetica";
        f = [NSFont fontWithName:name size:z] ?: [NSFont fontWithName:@"Helvetica" size:z];
    }
    b->font = f;
    b->size = f.pointSize * k;
    b->ink = look ? ([look[NSForegroundColorAttributeName] colorUsingColorSpace:NSColorSpace.sRGBColorSpace] ?: NSColor.blackColor) : (colour(s[@"color"]) ?: NSColor.whiteColor);
    b->seesText = b->ink.alphaComponent > 0.01;
    NSMutableParagraphStyle *p = [look[NSParagraphStyleAttributeName] mutableCopy] ?: [NSMutableParagraphStyle new];
    if (!look && s[@"align"]) p.alignment = aligned([s[@"align"] intValue]);
    b->para = p;
    NSMutableDictionary *rest = [NSMutableDictionary dictionary];
    for (NSString *n in @[ NSStrokeWidthAttributeName, NSStrokeColorAttributeName, NSKernAttributeName, NSLigatureAttributeName, NSUnderlineStyleAttributeName ])
        if (look[n]) rest[n] = look[n];
    NSDictionary *o = dict(d[@"stroke"]);
    if (o && !rest[NSStrokeWidthAttributeName] && [o[@"width"] doubleValue] > 0) {
        rest[NSStrokeWidthAttributeName] = @(-fabs([o[@"width"] doubleValue]));
        rest[NSStrokeColorAttributeName] = colour(o[@"color"]) ?: NSColor.blackColor;
    }
    b->look = rest;
    NSDictionary *h = dict(d[@"shadow"]);
    if (h) {
        double a = [h[@"angle"] doubleValue] * M_PI / 180, off = [h[@"offset"] doubleValue] * k;
        b->shadowX = cos(a) * off;
        b->shadowY = sin(a) * off;
        b->shadowBlur = [h[@"radius"] doubleValue] * k;
        b->shadow = [colour(h[@"color"]) ?: NSColor.blackColor colorWithAlphaComponent:h[@"opacity"] ? [h[@"opacity"] doubleValue] : 0.75];
    }
    return b;
}

- (NSDictionary *)attributes:(CGFloat)z {
    NSMutableDictionary *a = [look mutableCopy];
    a[NSFontAttributeName] = [NSFont fontWithDescriptor:font.fontDescriptor size:z] ?: font;
    a[NSForegroundColorAttributeName] = ink;
    if (a[NSKernAttributeName]) a[NSKernAttributeName] = @([a[NSKernAttributeName] doubleValue] * z / MAX(1, font.pointSize));
    return a;
}

// The text as the box shows it; map[i] = the place in the slide's text that character i comes from (chords are counted there).
- (NSString *)shown:(NSString *)text map:(NSMutableArray<NSNumber *> *)map {
    NSMutableString *o = [NSMutableString string];
    NSUInteger n = text.length;
    void (^add)(NSString *, NSUInteger) = ^(NSString *s, NSUInteger i) { [o appendString:s]; [map addObject:@(i)]; };
    for (NSUInteger i = 0; i < n; i++) {
        unichar c = [text characterAtIndex:i];
        if (c == '\r' && i + 1 < n && [text characterAtIndex:i + 1] == '\n') continue;
        if (c == '\n' || c == '\r' || c == 0x2028 || c == 0x2029) {
            if (linkTransform != 1) add(@"\n", i);
            else if (o.length && ![o hasSuffix:@" "]) add(@" ", i);
            continue;
        }
        if (linkTransform == 2 && c == ' ') {
            if (o.length && ![o hasSuffix:@"\n"]) add(@"\n", i);
            continue;
        }
        add([NSString stringWithCharacters:&c length:1], i);
        if (linkTransform == 3 && i + 1 < n && NSMaxRange([text rangeOfComposedCharacterSequenceAtIndex:i]) == i + 1) add(@"\n", i);
    }
    while (o.length && [NSCharacterSet.whitespaceAndNewlineCharacterSet characterIsMember:[o characterAtIndex:o.length - 1]]) {
        [o deleteCharactersInRange:NSMakeRange(o.length - 1, 1)];
        [map removeLastObject];
    }
    NSString *big = caps == 1 ? o.uppercaseString : caps == 3 || caps == 4 ? o.capitalizedString : o;
    return big.length == o.length ? big : o;
}
@end

@implementation Setting
- (BOOL)at:(NSUInteger)character x:(CGFloat *)x row:(NSInteger *)row {
    NSUInteger i = 0;
    while (i < map.count && map[i].unsignedIntegerValue < character) i++;
    if (!glyph.count) return NO;
    NSPoint p = glyph[MIN(i, glyph.count - 1)].pointValue;
    *x = p.x;
    *row = (NSInteger)p.y;
    return YES;
}
@end

// One try at a size. `fits` becomes NO when a word would have to be cut or the rows are higher than the box.
// `counts`: how many words each row has to have, or nil to wrap as ProPresenter does.
static Setting *setAt(Box *b, NSString *s, NSMutableArray *map, CGFloat size, BOOL chords, NSArray<NSNumber *> *counts, CGFloat tall, CGFloat *height, BOOL *fits) {
    BOOL scaled = b->scale >= 2;
    Setting *t = [Setting new];
    t->size = size;
    t->map = map;
    t->words = [NSMutableArray array];
    t->rowBase = [NSMutableArray array];
    t->rowChord = [NSMutableArray array];
    t->glyph = [NSMutableArray array];
    static NSLayoutManager *measure;
    if (!measure) measure = [NSLayoutManager new];
    NSDictionary *a = [b attributes:size];
    NSFont *f = a[NSFontAttributeName];
    NSCharacterSet *gap = NSCharacterSet.whitespaceAndNewlineCharacterSet;
    BOOL (^space)(NSUInteger) = ^BOOL(NSUInteger i) { return [gap characterIsMember:[s characterAtIndex:i]]; };
    CGFloat wide = MAX(1, b->r.size.width - b->in.left - b->in.right), k = size / MAX(1, b->font.pointSize);
    CGFloat line = [measure defaultLineHeightForFont:f], base = [measure defaultBaselineOffsetForFont:f], extra = 0;
    // Text that ProPresenter sizes itself has the extra height of a line half above and half below the letters.
    if (scaled) {
        line = [measure defaultLineHeightForFont:[NSFont fontWithDescriptor:f.fontDescriptor size:1000]] * size / 1000;
        extra = MAX(0, line - f.ascender + f.descender);
        base = f.ascender + extra / 2;
    }
    CGFloat full = line * (b->para.lineHeightMultiple > 0 ? b->para.lineHeightMultiple : 1);
    if (b->para.minimumLineHeight > 0) full = MAX(full, b->para.minimumLineHeight * k);
    if (b->para.maximumLineHeight > 0) full = MIN(full, b->para.maximumLineHeight * k);
    CGFloat above = chords ? line : 0, y = 0;
    t->rowHeight = full + above;
    *fits = YES;

    CTTypesetterRef ts = CTTypesetterCreateWithAttributedString((CFAttributedStringRef)[[NSAttributedString alloc] initWithString:s attributes:a]);
    NSUInteger n = s.length, i = 0;
    while (i < n) {
        NSRange nl = [s rangeOfString:@"\n" options:0 range:NSMakeRange(i, n - i)];
        NSUInteger stop = nl.location == NSNotFound ? n : nl.location;
        NSUInteger end = MIN(stop, i + (NSUInteger)MAX(1, CTTypesetterSuggestLineBreak(ts, (CFIndex)i, wide)));
        if (stop == i) end = i;
        if (counts) {
            NSUInteger left = (NSUInteger)t->rows < counts.count ? counts[(NSUInteger)t->rows].unsignedIntegerValue : NSUIntegerMax;
            for (end = i; end < n && left; left--) {
                while (end < n && space(end)) end++;
                if (end >= n) break;
                while (end < n && !space(end)) end++;
            }
            while (i < end && space(i)) i++;
            stop = n;
        }
        if (!counts && end > i && end < stop && !space(end - 1) && !space(end) && [s characterAtIndex:end - 1] != '-') *fits = NO;
        NSUInteger last = end;
        while (last > i && space(last - 1)) last--;
        CTLineRef l = CTTypesetterCreateLine(ts, CFRangeMake((CFIndex)i, (CFIndex)(last - i)));
        CGFloat w = last > i ? CTLineGetTypographicBounds(l, NULL, NULL, NULL) : 0;
        if (w > wide + 0.5) *fits = NO;
        NSTextAlignment al = b->para.alignment;
        CGFloat x = al == NSTextAlignmentCenter ? (wide - w) / 2 : al == NSTextAlignmentRight ? wide - w : 0;
        CGFloat bl = y + above + (full - line) * (scaled ? 0.5 : 1) + base;
        [t->rowBase addObject:@(bl)];
        [t->rowChord addObject:@(y + (scaled ? base : f.ascender))];
        for (NSUInteger j = t->glyph.count; j < i; j++) [t->glyph addObject:[NSValue valueWithPoint:NSMakePoint(x, t->rows)]];
        for (NSUInteger j = i; j < last; j++) [t->glyph addObject:[NSValue valueWithPoint:NSMakePoint(x + CTLineGetOffsetForStringIndex(l, (CFIndex)j, NULL), t->rows)]];
        for (NSUInteger j = i; j < last;) {
            while (j < last && space(j)) j++;
            NSUInteger e = j;
            while (e < last && !space(e)) e++;
            if (e > j) {
                Word *o = [Word new];
                o->s = [s substringWithRange:NSMakeRange(j, e - j)];
                o->at = j;
                o->row = t->rows;
                // The left edge: for a word written from right to left that is where it ends.
                o->x = x + MIN(CTLineGetOffsetForStringIndex(l, (CFIndex)j, NULL), CTLineGetOffsetForStringIndex(l, (CFIndex)e, NULL));
                o->y = bl;
                o->w = widthOf(o->s, a);
                [t->words addObject:o];
            }
            j = e;
        }
        CFRelease(l);
        y += full + above;
        t->rows++;
        if (counts) { i = end; while (i < n && space(i)) i++; }
        else if (end >= stop) i = stop + 1;
        else for (i = end; i < stop && space(i);) i++;
    }
    CFRelease(ts);
    // Native single-line fit leaves less leading than a wrapped block. Keep custom paragraph spacing intact.
    if (scaled && !chords && t->rows == 1 && full == line && extra > 0) {
        y -= extra * 0.585;
        t->rowBase[0] = @(t->rowBase[0].doubleValue - extra * 0.35);
        t->rowChord[0] = @(t->rowChord[0].doubleValue - extra * 0.35);
        for (Word *word in t->words) word->y -= extra * 0.35;
    }
    *height = y;
    if (y > tall + 0.5) *fits = NO;
    return t;
}

static void move(Setting *t, CGFloat x0, CGFloat y0) {
    for (Word *w in t->words) { w->x += x0; w->y += y0; }
    for (NSUInteger i = 0; i < t->rowBase.count; i++) {
        t->rowBase[i] = @(t->rowBase[i].doubleValue + y0);
        t->rowChord[i] = @(t->rowChord[i].doubleValue + y0);
    }
    for (NSUInteger i = 0; i < t->glyph.count; i++) {
        NSPoint p = t->glyph[i].pointValue;
        t->glyph[i] = [NSValue valueWithPoint:NSMakePoint(p.x + x0, p.y)];
    }
}

Setting *setWords(Box *b, NSString *text, BOOL withChords, Setting *like) {
    NSMutableArray *map = [NSMutableArray array];
    NSString *s = [b shown:text map:map];
    CGFloat tall = MAX(1, b->r.size.height - b->in.top - b->in.bottom), h = 0, z = b->size;
    BOOL fits, chords = withChords && b->chords;
    if (chords) tall += PAD;
    NSMutableArray<NSNumber *> *counts = nil;
    if (like) {                  // the same words in the same rows as there
        counts = [NSMutableArray array];
        for (NSInteger r = 0; r < like->rows; r++) {
            NSUInteger k = 0;
            for (Word *w in like->words) k += w->row == r;
            if (k) [counts addObject:@(k)];
        }
    }
    setAt(b, s, map, z, chords, counts, tall, &h, &fits);
    BOOL down = (like || b->scale == 2 || b->scale == 4) && !fits, up = (b->scale == 3 || b->scale == 4) && fits && s.length;
    if (down || up) {           // the biggest size that fits
        CGFloat lo = down ? 1 : z, hi = down ? z : MAX(z, tall * 2);
        for (int i = 0; i < 18; i++) {
            CGFloat mid = (lo + hi) / 2;
            setAt(b, s, map, mid, chords, counts, tall, &h, &fits);
            if (fits) lo = mid; else hi = mid;
        }
        z = lo;
    }
    Setting *t = setAt(b, s, map, z, chords, counts, tall, &h, &fits);
    move(t, b->r.origin.x + b->in.left, b->r.origin.y + b->in.top + (b->valign == 1 ? (tall - h) / 2 : b->valign == 2 ? tall - h : 0));
    return t;
}

BOOL sameRows(Setting *a, Setting *b) {
    if (a->words.count != b->words.count) return NO;
    for (NSUInteger i = 0; i < a->words.count; i++) if (a->words[i]->row != b->words[i]->row) return NO;
    return YES;
}

CGRect inkOf(Setting *t) {
    CGRect r = CGRectNull;
    for (Word *w in t->words) r = CGRectUnion(r, CGRectMake(w->x, w->y - t->size * 0.72, w->w, t->size * 0.72));
    return r;
}
