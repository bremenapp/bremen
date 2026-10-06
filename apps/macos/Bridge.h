#ifndef SITTA_DESKTOP_H
#define SITTA_DESKTOP_H
char *sitta_desktop_request(const char *input);
void sitta_desktop_free(char *value);
void sitta_desktop_observe(void (*callback)(void));
#endif
