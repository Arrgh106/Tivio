# shellcheck shell=sh
# Storage objects through the public Storage API, for the backup smoke
# tests: Storage keeps each object's Content-Type and Cache-Control in
# extended attributes of its file, and a GET of a file without them answers
# with the fallbacks application/octet-stream and no-cache (Storage 1.60 and
# older: HTTP 500, ENODATA). Checking that the file exists is not enough.

# storage_upload BASE_URL SERVICE_KEY OBJECT_PATH FILE CONTENT_TYPE CACHE_CONTROL:
# upload FILE as OBJECT_PATH (BUCKET/NAME). The key goes to curl in a header
# file, not as an argument.
storage_upload() {
    upload_headers=$(mktemp)
    printf 'apikey: %s\nAuthorization: Bearer %s\n' "$2" "$2" > "$upload_headers"
    upload_status=$(curl -sS -o /dev/null -w '%{http_code}' -X POST \
        -H "@$upload_headers" \
        -H "Content-Type: $5" \
        -H "Cache-Control: $6" \
        -H "x-upsert: true" \
        --data-binary "@$4" \
        "$1/storage/v1/object/$3")
    rm -f "$upload_headers"
    [ "$upload_status" = 200 ] || {
        echo "Upload of $3 failed with HTTP $upload_status" >&2
        return 1
    }
}

# storage_delete BASE_URL SERVICE_KEY OBJECT_PATH: remove the object (cleanup).
storage_delete() {
    delete_headers=$(mktemp)
    printf 'apikey: %s\nAuthorization: Bearer %s\n' "$2" "$2" > "$delete_headers"
    curl -sS -o /dev/null -X DELETE -H "@$delete_headers" "$1/storage/v1/object/$3" || true
    rm -f "$delete_headers"
}

# storage_public_get BASE_URL OBJECT_PATH FILE: GET the public object; prints
# "STATUS CONTENT_TYPE|CACHE_CONTROL" and writes the body to FILE.
storage_public_get() {
    get_headers=$(mktemp)
    get_status=$(curl -sS -o "$3" -D "$get_headers" -w '%{http_code}' \
        "$1/storage/v1/object/public/$2")
    get_type=$(tr -d '\r' < "$get_headers" | sed -n 's/^[Cc]ontent-[Tt]ype: *//p' | tail -n 1)
    get_cache=$(tr -d '\r' < "$get_headers" | sed -n 's/^[Cc]ache-[Cc]ontrol: *//p' | tail -n 1)
    rm -f "$get_headers"
    printf '%s %s|%s\n' "$get_status" "$get_type" "$get_cache"
}

# storage_expect_object BASE_URL OBJECT_PATH ORIGINAL CONTENT_TYPE CACHE_CONTROL
# WHAT: the GET answers 200 with these headers and the original bytes; fails
# with a message naming WHAT otherwise.
storage_expect_object() {
    expect_body=$(mktemp)
    expect_result=$(storage_public_get "$1" "$2" "$expect_body")
    if [ "$expect_result" != "200 $4|$5" ]; then
        echo "$6: GET $2 answered \"$expect_result\", expected \"200 $4|$5\"" >&2
        head -c 300 "$expect_body" >&2 || true
        echo >&2
        rm -f "$expect_body"
        return 1
    fi
    if ! cmp -s "$expect_body" "$3"; then
        echo "$6: GET $2 returned other bytes than were uploaded" >&2
        rm -f "$expect_body"
        return 1
    fi
    rm -f "$expect_body"
}
