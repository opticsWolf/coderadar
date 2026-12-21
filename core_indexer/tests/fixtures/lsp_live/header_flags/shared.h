#ifndef SHARED_H
#define SHARED_H

#ifdef __cplusplus
static inline int shared_mode() {
  return 11;
}
#else
static inline int shared_mode(void) {
  return 22;
}
#endif

static inline int use_shared_mode(void) {
  return shared_mode();
}

#endif
