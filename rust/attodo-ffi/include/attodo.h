/*
 * attodo: the attodo sync engine as a C library.
 *
 * The same engine as the Rust crate `attodo-sync` and the npm package
 * `attodo-sync`, with the npm package's API, in JSON. Built from
 * rust/attodo-ffi as libattodo.a, libattodo.dylib, libattodo.so or
 * attodo.dll. See docs/ in the repository for guides.
 *
 * JSON in, JSON out
 * -----------------
 * Every function that returns `char *` returns JSON text that the caller
 * frees with attodo_string_free(). Except for attodo_sim_answer(), it is an
 * envelope:
 *
 *   {"ok":true}                                   nothing to return
 *   {"ok":true,"value":...}                       a value
 *   {"ok":false,"error":{"name":...,"code":...,"message":...}}
 *
 * Error names:
 *   EditFailure      the engine refused an edit. code: ReadOnly, Deleted,
 *                    NotFound, TooLarge, InvalidValue, UnknownSpace,
 *                    Template, Unsent, ...
 *   SyncFailure      a space couldn't be synced at all. code: Transport:Network,
 *                    AccessLost:SpaceDeleted, Blocked, ... (the engine's
 *                    SyncError::name)
 *   InvalidArgument  an argument didn't read (wrong type, bad date, NULL)
 *   InvalidState     code Syncing: a sync of this device is already running;
 *                    NotSyncing: none is; Busy: the device is in use
 *   Panic            a bug in the engine; the device refuses further calls
 *
 * Shapes (ObjectRef, ObjectInfo, Lists, Row, SpaceInfo, SyncReport, DeviceJson, the
 * transport's requests and answers) are the TypeScript types the npm
 * package declares, in rust/attodo-wasm/src/lib.rs. Times are epoch
 * microseconds (JSON numbers); dates are "YYYY-MM-DD" (the user's local
 * date); spaces are space references, "at:space/<did>/<type>/<key>".
 *
 * Threads
 * -------
 * A device has a lock: call it from any thread, and calls on it run one
 * at a time. A sync never holds the lock while a request is out, so the
 * app can read and edit the device between attodo_sync_start() and the
 * end of the sync.
 */
#ifndef ATTODO_H
#define ATTODO_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct AttodoDevice AttodoDevice;
typedef struct AttodoSim AttodoSim;

/* The library's version, which is the engine's. Static: don't free it. */
const char *attodo_version(void);

/* Frees a string this library returned. NULL is ignored. */
void attodo_string_free(char *s);

/* ---------------------------------------------------------------- devices */

/*
 * A new device for the account `me` (a DID). `clock_id` (0-1023) and `seed`
 * are chosen at random once per install; they're saved with the device.
 * Returns an envelope; on success *out is the device, else NULL.
 */
char *attodo_device_new(const char *me, uint16_t clock_id, uint64_t seed, AttodoDevice **out);

/* A device that "toJson" saved, read back exactly or not at all. */
char *attodo_device_load(const char *saved_json, AttodoDevice **out);

/* Frees a device, and any sync of it that is running. NULL is ignored. */
void attodo_device_free(AttodoDevice *device);

/*
 * Calls a method of the device: `method` is the npm package's name for it,
 * `args_json` a JSON object of its arguments by name (NULL for none).
 *
 * An argument marked ? may be left out.
 *
 * The device:
 *   me                 {}                                  -> string
 *   clockId            {}                                  -> number
 *   syncing            {}                                  -> boolean
 *   toJson             {}                                  -> DeviceJson, to save
 *   pending            {}                                  -> number
 *
 * Spaces:
 *   addSpace           {space, kind: "personal"|"shared"}
 *   removeSpace        {space, discard?: boolean}          (not while syncing)
 *   personalSpace      {}                                  -> string, or no value
 *   spaces             {}                                  -> SpaceInfo[]
 *   spaceTitle         {space}                             -> string
 *   joinList           {space, nowMicros}
 *   leaveList          {space}
 *   adoptNow           {space, did}                        -> number
 *   rejected           {space}                             -> RejectedWrite[]
 *   dismissRejected    {space, path?: RecordPath}
 *
 * Reading:
 *   lists              {today, utcOffsetMinutes?}          -> Lists
 *   spaceList          {space}                             -> Listed[]
 *   rows               {listed: Listed[], today}           -> Row[]
 *   object             {object: ObjectRef}                 -> ObjectInfo, or no value
 *   objects            {space, collection}                 -> ObjectInfo[]
 *   checklist          {object}                            -> ObjectInfo[]
 *   plan               {subject: PlanSubject}              -> Fields
 *   movedTo            {object}                            -> ObjectRef, or no value
 *   occurrences        {object, after, limit, utcOffsetMinutes?} -> string[]
 *   positionBetween    {before?, after?}                   -> string
 *
 * Editing:
 *   addTodo            {space, title, when, today, nowMicros} -> ObjectRef
 *   create             {space, collection, fields: Fields, nowMicros, id?} -> ObjectRef
 *   set                {object, register, value?, nowMicros}  (no value clears)
 *   setPlan            {subject, register, value?, nowMicros} (no value clears)
 *   clearPlan          {subject, nowMicros}
 *   setTitle           {object, title, nowMicros}
 *   setNotes           {object, notes, nowMicros}          (empty clears)
 *   toggleDone         {object, nowMicros}
 *   setState           {object, state: "open"|"completed"|"canceled", nowMicros}
 *   schedule           {object, when, today, nowMicros}
 *   trash              {object, trashed: boolean, nowMicros}
 *   deleteForever      {object, nowMicros}
 *   reorder            {objects: ObjectRef[], nowMicros}
 *   reorderToday       {objects, today, nowMicros}
 *   moveToSpace        {object, space, nowMicros, placement?} -> ObjectRef
 *   materializeRepeats {today, nowMicros, utcOffsetMinutes?}  -> ObjectRef[]
 *
 * `when` is "inbox", "today", "evening", "tomorrow", "anytime" or "someday".
 * `utcOffsetMinutes` is the user's offset from UTC, east positive. Left out,
 * the last one given stands; a device starts at 0.
 */
char *attodo_device_call(const AttodoDevice *device, const char *method, const char *args_json);

/* ---------------------------------------------------------------- syncing */

/*
 * Syncing one space is a loop the app drives:
 *
 *   step = attodo_sync_start(device, space, now)
 *   while step's value is {"request": R}:
 *     send R to the right host; answer = its Result
 *     step = attodo_sync_resume(device, answer)
 *   step's value is {"report": SyncReport}, or step is an error
 *
 * A request is {"method", "space", ...} with the arguments of the npm
 * package's Transport method of that name:
 *
 *   listWriters   {space, since?, cursor?}          -> WritersPage
 *   listRepoOps   {space, repo, since, cursor?}     -> OpsPage
 *   getRecord     {space, repo, path}               -> {cid, value}, or no value
 *   getSnapshot   {space, repo}                     -> Snapshot
 *   applyWrites   {space, writes}                   -> WriteOk
 *
 * An answer is a Result: {"ok":true,"value":...} or {"ok":false,"error":E},
 * where E is {"kind":"network","message"}, {"kind":"server","status",
 * "message"}, {"kind":"rateLimited","retryAfterMs"} or {"kind":"xrpc",
 * "status","error","message"}. An answer that doesn't read counts as an
 * invalid response from the host: that space is tried again next time.
 *
 * An error named SyncFailure ends the sync: the space couldn't be synced
 * at all (offline, rate limited, access lost). Problems with one repo or
 * one write are in the report instead.
 */
char *attodo_sync_start(const AttodoDevice *device, const char *space, uint64_t now_micros);
char *attodo_sync_resume(const AttodoDevice *device, const char *answer_json);

/*
 * Abandons the running sync, if any, as if its request were never
 * answered. Nothing is lost: unsent changes go with the next sync.
 */
void attodo_sync_cancel(const AttodoDevice *device);

/* ---------------------------------------------------- the simulated network */

/* An in-memory network: a PDS per account and a space host. For tests. */
AttodoSim *attodo_sim_new(void);
void attodo_sim_free(AttodoSim *sim);

/*
 *   createSpace   {space, writers?: string[], readers?: string[]}
 *   removeWriter  {space, did}
 *   allowWriter   {space, did}
 *   fail          {did, error: E, skip?}   the next call by did fails, unapplied
 *   loseResponse  {did}                    the next applyWrites by did is applied, its answer lost
 */
char *attodo_sim_call(const AttodoSim *sim, const char *method, const char *args_json);

/*
 * Answers a sync's request as the account `did`. Returns the answer itself,
 * not an envelope: pass it to attodo_sync_resume() as it is.
 */
char *attodo_sim_answer(const AttodoSim *sim, const char *did, const char *request_json);

#ifdef __cplusplus
}
#endif

#endif /* ATTODO_H */
