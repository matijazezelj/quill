# quill-passkey

Lets quill use passkeys on a phone: it shows a QR code, finds the phone over
Bluetooth and talks to it through the phone maker's tunnel server (FIDO hybrid
transport). quill starts one process per request. quill starts it from
`../lib/quill/` next to its own folder, or `../Helpers/` in the macOS app, and has
no phone passkeys without it. Not run on macOS yet.

It takes one line of JSON on stdin and writes one event per line to stdout.
Closing stdin cancels. Requests end after 2 minutes.

```
-> {"v":1,"origin":"https://example.com","ceremony":{"type":"get", ...}}
<- {"event":"qr","site":"example.com","size":33,"modules":"<base64 bits, row by row>"}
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
