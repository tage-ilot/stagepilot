// How a box of a ProPresenter stage layout sets words: the same font, size, wrapping and place as ProPresenter itself.
#import <Cocoa/Cocoa.h>
#import <CoreText/CoreText.h>

@interface Box : NSObject {
  @public
    BOOL next, chords, seesText;
    CGRect r;
    NSEdgeInsets in;
    NSDictionary *look;
    NSFont *font;
    NSColor *ink, *chordInk, *shadow;
    NSParagraphStyle *para;
    CGFloat size, opacity, shadowX, shadowY, shadowBlur;
    int scale, valign, linkTransform, caps, notation;
}
+ (Box *)from:(NSDictionary *)d scale:(CGFloat)k dx:(CGFloat)dx dy:(CGFloat)dy;
- (NSString *)shown:(NSString *)text map:(NSMutableArray<NSNumber *> *)map;
- (NSDictionary *)attributes:(CGFloat)size;
@end

// x, y: left end of the baseline, from the top left of the picture.
@interface Word : NSObject {
  @public
    NSString *s;
    CGFloat x, y, w;
    NSUInteger at;
    NSInteger row;
}
@end

@interface Setting : NSObject {
  @public
    CGFloat size, rowHeight;
    NSInteger rows;
    NSMutableArray<Word *> *words;
    NSMutableArray<NSNumber *> *rowBase, *rowChord, *map;
    NSMutableArray<NSValue *> *glyph;
}
/// Where a character of the slide's text stands.
- (BOOL)at:(NSUInteger)character x:(CGFloat *)x row:(NSInteger *)row;
@end

BOOL isBlank(NSString *s);
CGFloat widthOf(NSString *s, NSDictionary *attributes);
/// Sets a slide's text in a box. `like`: keep the words in the rows of that setting (then the size may go down in any box).
Setting *setWords(Box *b, NSString *text, BOOL withChords, Setting *like);
BOOL sameRows(Setting *a, Setting *b);
CGRect inkOf(Setting *t);
