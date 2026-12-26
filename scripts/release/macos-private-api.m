// Which names in a finished program macOS itself knows and doesn't document. Used by macos-private-api.sh.
//   known <file with every public name, one per line> <program>
// prints, one per line:
//   selector <name>   a method name starting with "_" that some class of the system implements
//   class <name>      a class of the system that no public header mentions
// The Objective-C runtime takes names as texts that end with a zero byte, so only those are looked at. Such a text can
// follow another one without a gap, so the end of a longer word counts too, from LONG letters on. The program's symbol
// table (its last part) holds the C functions it calls, "_close" and so on, which are no method names: it is left out.
#import <Cocoa/Cocoa.h>
#import <mach-o/loader.h>
#import <objc/runtime.h>

enum { LONG = 20, MOST = 512 };

static NSMutableSet *hidden, *seen;
static NSSet *documented;

static void look(const char *name) {
  NSString *s = @(name);
  if (!s.length || [seen containsObject:s]) return;
  if ([hidden containsObject:s]) {
    [seen addObject:s];
    printf("selector %s\n", name);
  }
  // Only the system's own, which have its prefixes (NS, CA, WK): "ClientConnection" is anybody's word.
  if (isupper((unsigned char)name[0]) && isupper((unsigned char)name[1]) && objc_getClass(name) && ![documented containsObject:s]) {
    [seen addObject:s];
    printf("class %s\n", name);
  }
}

/// Where the symbol table starts; the whole file for anything but a plain 64-bit program.
static size_t code_end(NSData *program) {
  const struct mach_header_64 *h = program.bytes;
  if (program.length < sizeof *h || h->magic != MH_MAGIC_64) return program.length;
  const char *at = (const char *)(h + 1), *stop = at + h->sizeofcmds;
  if (sizeof *h + h->sizeofcmds > program.length) return program.length;
  for (uint32_t i = 0; i < h->ncmds && at + sizeof(struct segment_command_64) <= stop; i++) {
    const struct segment_command_64 *s = (const void *)at;
    if (s->cmd == LC_SEGMENT_64 && !strncmp(s->segname, SEG_LINKEDIT, 16) && s->fileoff < program.length)
      return s->fileoff;
    if (!s->cmdsize) break;
    at += s->cmdsize;
  }
  return program.length;
}

static BOOL word(char c) { return c == '_' || c == ':' || isalnum((unsigned char)c); }

int main(int argc, char **argv) {
  @autoreleasepool {
    if (argc != 3) return 2;
    for (NSString *f in @[
           @"WebKit", @"Metal", @"MetalKit", @"QuartzCore", @"Carbon", @"CoreText", @"CoreVideo", @"Security",
           @"ScreenCaptureKit", @"AVFoundation", @"UserNotifications", @"QuickLookUI", @"SystemConfiguration"
         ])
      [[NSBundle bundleWithPath:[NSString stringWithFormat:@"/System/Library/Frameworks/%@.framework", f]] load];
    NSString *text = [NSString stringWithContentsOfFile:@(argv[1]) encoding:NSUTF8StringEncoding error:nil];
    NSData *program = [NSData dataWithContentsOfFile:@(argv[2])];
    if (!text || !program) return 2;
    documented = [NSSet setWithArray:[text componentsSeparatedByString:@"\n"]];

    hidden = [NSMutableSet set];
    seen = [NSMutableSet set];
    unsigned n = 0;
    Class *classes = objc_copyClassList(&n);
    for (unsigned i = 0; i < n; i++)
      // No message to them: some classes answer none.
      for (int k = 0; k < 2; k++) {
        Class c = k ? object_getClass(classes[i]) : classes[i];
        unsigned m = 0;
        Method *methods = class_copyMethodList(c, &m);
        for (unsigned j = 0; j < m; j++) {
          const char *name = sel_getName(method_getName(methods[j]));
          if (name[0] == '_') [hidden addObject:@(name)];
        }
        free(methods);
      }
    free(classes);
    // The check of the check: AppKit alone has thousands, and this one has been there for years.
    if (hidden.count < 1000 || ![hidden containsObject:@"_zoomFill:"]) return 2;

    const char *b = program.bytes;
    size_t len = code_end(program);
    char name[MOST + 1];
    for (size_t end = 1; end < len; end++) {
      if (b[end] != 0 || !word(b[end - 1])) continue;
      size_t start = end;
      while (start > 0 && end - start < MOST && word(b[start - 1])) start--;
      size_t size = end - start;
      if (size < 4) continue;
      memcpy(name, b + start, size);
      name[size] = 0;
      look(name);
      for (size_t i = 1; i + LONG <= size; i++)
        if (name[i] == '_' || (isupper((unsigned char)name[i]) && !isupper((unsigned char)name[i - 1]))) look(name + i);
    }
  }
  return 0;
}
