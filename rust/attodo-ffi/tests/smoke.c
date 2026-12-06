/*
 * The C library from C, against its header: add a to-do, sync it over the
 * simulated network, and check it was written. CI builds and runs it:
 *
 *   cargo build -p attodo-ffi
 *   cc attodo-ffi/tests/smoke.c -Iattodo-ffi/include target/debug/libattodo.a \
 *     -lpthread -ldl -lm -o target/smoke && target/smoke
 *
 * A real app reads the JSON with a JSON library. This one only looks for
 * text, relying on the library writing objects' keys in sorted order.
 */
#include "attodo.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int failed(const char *what, char *envelope) {
    fprintf(stderr, "%s: %s\n", what, envelope ? envelope : "(null)");
    attodo_string_free(envelope);
    return 1;
}

static int is_ok(const char *envelope) {
    return envelope && strncmp(envelope, "{\"ok\":true", 10) == 0;
}

/* The request a step asks for, or NULL once the sync is done. */
static char *request_of(const char *step) {
    const char *prefix = "{\"ok\":true,\"value\":{\"request\":";
    size_t n = strlen(prefix), len = strlen(step);
    if (strncmp(step, prefix, n) != 0 || len < n + 2) return NULL;
    size_t body = len - n - 2; /* without the closing "}}" */
    char *r = malloc(body + 1);
    memcpy(r, step + n, body);
    r[body] = '\0';
    return r;
}

int main(void) {
    const char *me = "did:plc:alice";
    const char *space = "at:space/did:plc:alice/at.todos.personalSpace/self";
    char args[512];

    AttodoSim *sim = attodo_sim_new();
    snprintf(args, sizeof args, "{\"space\":\"%s\"}", space);
    char *r = attodo_sim_call(sim, "createSpace", args);
    if (!is_ok(r)) return failed("createSpace", r);
    attodo_string_free(r);

    AttodoDevice *device = NULL;
    r = attodo_device_new(me, 7, 0x5eed, &device);
    if (!is_ok(r) || !device) return failed("attodo_device_new", r);
    attodo_string_free(r);

    snprintf(args, sizeof args, "{\"space\":\"%s\",\"kind\":\"personal\"}", space);
    r = attodo_device_call(device, "addSpace", args);
    if (!is_ok(r)) return failed("addSpace", r);
    attodo_string_free(r);

    snprintf(args, sizeof args,
             "{\"space\":\"%s\",\"title\":\"Buy milk\",\"when\":\"today\",\"today\":\"2026-12-06\",\"nowMicros\":1765000000000000}",
             space);
    r = attodo_device_call(device, "addTodo", args);
    if (!is_ok(r)) return failed("addTodo", r);
    attodo_string_free(r);

    int requests = 0;
    char *step = attodo_sync_start(device, space, 1765000000000001ULL);
    for (;;) {
        if (!is_ok(step)) return failed("sync", step);
        char *request = request_of(step);
        if (!request) break;
        char *answer = attodo_sim_answer(sim, me, request);
        free(request);
        attodo_string_free(step);
        step = attodo_sync_resume(device, answer);
        attodo_string_free(answer);
        requests++;
    }
    if (!strstr(step, "\"written\":1")) return failed("the report", step);
    attodo_string_free(step);

    r = attodo_device_call(device, "pending", NULL);
    if (strcmp(r, "{\"ok\":true,\"value\":0}") != 0) return failed("pending", r);
    attodo_string_free(r);

    r = attodo_device_call(device, "toggleDone", "{\"object\":{}}");
    if (!strstr(r, "\"name\":\"InvalidArgument\"")) return failed("a bad argument", r);
    attodo_string_free(r);

    attodo_device_free(device);
    attodo_sim_free(sim);
    printf("attodo %s: synced in %d requests\n", attodo_version(), requests);
    return 0;
}
