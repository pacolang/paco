extern char *getenv(const char *name);

int harness_env_is_set(void) {
    const char *value = getenv("PACO_HARNESS");
    return value != 0 && value[0] == '4' && value[1] == '2' && value[2] == '\0';
}
