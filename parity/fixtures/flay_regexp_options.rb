a = [/\p{Word}/, /\xef\xbb\xbf/, /[\x80-\xff]/n, /é/, /A/, /é/, /a/u, /a/n, /\M-\C-x/n, /\101\201/n]
b = [/(?<name>x)\k<name>/, /#{1}a/o, /a#{1}/u, /\cA/]
