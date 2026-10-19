#ifndef SITTA_DESKTOP_H
#define SITTA_DESKTOP_H
#include <stdint.h>
char *sitta_desktop_request(const char *input);
void sitta_desktop_free(char *value);
void sitta_desktop_observe(void (*callback)(uint32_t scopes));
#endif
