catch {try {error x} on err {} {puts else-ran}} m
puts "T1: $m"
catch {try {error x} on 99 {} {puts else-ran}} m
puts "T2: $m"
catch {try {error x} on 1 {puts hit1} {puts else-ran}} m
puts "T3: $m"
catch {try {return} on ok {} {puts else-ran}} m
puts "T4: $m"
catch {try {error x} on {error} {puts matched-brace} {puts else-ran}} m
puts "T5: $m"
catch {try {error x} on * {} {puts else}} m
puts "W: $m"
catch {try {error x} on {error break} {puts hit-both} {puts else}} m
puts "L: $m"
catch {try {puts RAN; error x} on err {} {puts else}} m
puts "M: $m"
