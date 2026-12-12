// The macOS SDK ships libarchive.tbd without the public header. Import only
// the stable memory/ZIP reader ABI. No filesystem extraction APIs.
#include <stdint.h>
#include <sys/types.h>
struct archive;
struct archive_entry;
struct archive *archive_read_new(void);
int archive_read_support_format_zip_seekable(struct archive *);
int archive_read_open_memory(struct archive *, const void *, size_t);
int archive_read_next_header(struct archive *, struct archive_entry **);
const char *archive_entry_pathname_utf8(struct archive_entry *);
int archive_entry_is_encrypted(struct archive_entry *);
int64_t archive_entry_size(struct archive_entry *);
ssize_t archive_read_data(struct archive *, void *, size_t);
int archive_read_free(struct archive *);
