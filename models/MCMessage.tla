---- MODULE MCMessage ----
EXTENDS AczMessage
Req2 == {<<"A", "B">>}
Ask2 == {<<"B", "A">>}
Req3 == {<<"A", "B">>, <<"B", "C">>}
Ask3 == {<<"B", "A">>, <<"C", "B">>, <<"C", "A">>}
ReqM == {<<"A", "B">>, <<"B", "A">>}
====
