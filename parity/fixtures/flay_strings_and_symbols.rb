def a
  call("é", :x, /a/i, 1..2)
  call("é", :x, /a/i, 1..2)
end

def a
  call("é", :x, /a/m, 1..2)
  call("é", :x, /a/i, 1...2)
end
