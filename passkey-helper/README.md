# quill-passkey

Lets quill use passkeys on a phone: it shows a QR code, finds the phone over
Bluetooth and talks to it through the phone maker's tunnel server (FIDO hybrid
transport). quill starts one process per request. Not connected to quill yet,
and Linux only until `pxp` is patched for macOS.

It takes one line of JSON on stdin and writes one event per line to stdout.
Closing stdin cancels. Requests end after 2 minutes.

```
-> {"v":1,"origin":"https://example.com","ceremony":{"type":"get", ...}}
<- {"event":"qr","size":33,"modules":"<base64 bits, row by row>"}
<- {"event":"connecting"}
<- {"event":"approve"}
<- {"event":"done","response":{...}}
<- {"event":"failed","error":"NotAllowedError","reason":"timeout"}
```

`ceremony` and `response` are what `assets/webauthn.js` sends and takes. The QR
code holds a one-time secret: don't log it.

`public_suffix_list.dat` is built in. To update it, replace it with
<https://publicsuffix.org/list/public_suffix_list.dat> and run the tests.

`cargo test` needs neither a phone nor Bluetooth.
