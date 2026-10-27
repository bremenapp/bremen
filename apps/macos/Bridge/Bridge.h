#ifndef APP_DESKTOP_H
#define APP_DESKTOP_H
const char *app_desktop_product(void);
#include <stdint.h>
char *app_desktop_request(const char *input);
void app_desktop_free(char *value);
void app_desktop_observe(void (*callback)(uint32_t scopes));
#endif
