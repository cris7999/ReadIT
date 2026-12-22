#!/usr/bin/env bash
# Makes the certificates of the tests with OpenSSL: a person signed by an
# authority signed by another, as real ones. Password: "clave ñ".
set -euo pipefail
out="$(cd "$(dirname "$0")/.." && pwd)/crates/readit-sign/assets/test"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$out"
cd "$work"

authority() { # name subject [signer]
    openssl req -newkey rsa:2048 -nodes -keyout "$1.key" -subj "$2" -utf8 -out "$1.csr" 2>/dev/null
    printf 'basicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign,cRLSign\nsubjectKeyIdentifier=hash\n' >"$1.ext"
    if [ $# -gt 2 ]; then by=(-CA "$3.crt" -CAkey "$3.key" -CAcreateserial); else by=(-signkey "$1.key"); fi
    openssl x509 -req -in "$1.csr" "${by[@]}" -days 36500 -extfile "$1.ext" -out "$1.crt" 2>/dev/null
}
person() { # name subject days key-options...
    local name=$1 subject=$2 days=$3
    shift 3
    openssl req -newkey "$@" -nodes -keyout "$name.key" -subj "$subject" -utf8 -out "$name.csr" 2>/dev/null
    printf 'keyUsage=critical,digitalSignature,nonRepudiation\nsubjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid\n' >"$name.ext"
    openssl x509 -req -in "$name.csr" -CA middle.crt -CAkey middle.key -CAcreateserial \
        -days "$days" -extfile "$name.ext" -out "$name.crt" 2>/dev/null
}
bundle() { # name file options...
    local name=$1 file=$2
    shift 2
    openssl pkcs12 -export -inkey "$name.key" -in "$name.crt" -certfile chain.pem \
        -passout "pass:clave ñ" -name "$name" "$@" -out "$out/$file.p12"
}

authority root "/C=ES/O=Pruebas/CN=Raíz de pruebas"
authority middle "/C=ES/O=Pruebas/CN=Usuarios de pruebas" root
cat middle.crt root.crt >chain.pem
person rsa "/C=ES/serialNumber=IDCES-00000000T/GN=ANA/SN=PEÑA/CN=PEÑA PÉREZ ANA - 00000000T" 36500 rsa:2048
person curve "/C=ES/CN=Curva" 36500 ec -pkeyopt ec_paramgen_curve:P-256
person curve384 "/C=ES/CN=Curva 384" 36500 ec -pkeyopt ec_paramgen_curve:P-384
bundle rsa rsa
# As old browsers export them.
bundle rsa old -legacy
bundle curve curve
bundle curve384 curve384
cp root.crt "$out/root.crt"
