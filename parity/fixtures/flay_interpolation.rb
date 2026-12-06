x = "a" "b#{c}" "d"
y = "a#{b}" \
  "c#{d}e"
z = :"a#{b}c"
w = /a#{b}c/i
v = `a#{b}`
u = <<~TXT
  one #{two}
  three
TXT
t = "#{"nested #{deep}"}tail"
